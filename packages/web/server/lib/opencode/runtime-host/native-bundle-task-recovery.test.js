import { afterEach, expect, test } from 'vitest';
import fs from 'node:fs/promises';
import path from 'node:path';
import { randomUUID } from 'node:crypto';
import { recoverStoppedBundleManagedTasks } from './native-bundle-task-recovery.js';
import { removeStoppedBundles, stoppedBundle } from './native-stopped-bundle.fixture.js';
import { MANAGED_NATIVE_JOB_PROOF_DIRECTORY, compactManagedOrchestrationState, createManagedTaskRecord, createManagedTaskResultEnvelope,
  decodeManagedNativeJobProofShard, encodeManagedNativeJobProofShard, managedNativeJobProofShard } from '@devryan/orchestration-runtime';

afterEach(removeStoppedBundles);
const fixture = stoppedBundle;

test('cold recovery settles a stopped active task once without relaunching its resume or queued sibling', async () => {
  const f = await fixture();
  expect(await recoverStoppedBundleManagedTasks(f)).toEqual({ status: 'recovered' });
  const saved = await f.read();
  expect(saved.tasks.find(task => task.taskId === f.running.taskId)).toMatchObject({ status: 'interrupted',
    childSessionId: f.running.childSessionId, recoverablePreview: f.running.recoverablePreview, canonicalRefs: f.running.canonicalRefs });
  expect(saved.tasks.find(task => task.taskId === 'dvr_task_queued')?.status).toBe('queued');
  expect(saved.resultEnvelopes).toHaveLength(1);
  const bytes = await fs.readFile(f.ledgerFile, 'utf8');
  expect(await recoverStoppedBundleManagedTasks(f)).toEqual({ status: 'clean' });
  expect(await fs.readFile(f.ledgerFile, 'utf8')).toBe(bytes);
  await expect(fs.access(path.join(path.dirname(f.ledgerFile), 'owner.lock'))).rejects.toMatchObject({ code: 'ENOENT' });
});

for (const kind of ['missing-receipt', 'unconfined-receipt', 'active-owner', 'unverifiable-owner', 'provider-writer', 'symlink-receipt']) {
  test(`cold recovery refuses ${kind} evidence and preserves the active ledger`, async () => {
    const f = await fixture();
    if (kind === 'missing-receipt') await fs.unlink(f.receiptFile);
    if (kind === 'unconfined-receipt') await fs.writeFile(f.receiptFile, JSON.stringify({ terminated: true, confined: false, cancelled: true, exitCode: 130 }));
    if (kind === 'active-owner') await fs.writeFile(path.join(path.dirname(f.ledgerFile), 'owner.lock'), JSON.stringify({ version: 1, pid: process.pid, token: randomUUID(), acquiredAt: Date.now() }));
    if (kind === 'unverifiable-owner') await fs.writeFile(path.join(path.dirname(f.ledgerFile), 'owner.lock'), '{}');
    if (kind === 'provider-writer') await fs.writeFile(path.join(f.launch.global.state, 'managed-native-provider-processes.json'), JSON.stringify({ version: 2, processes: [{ childPid: process.pid }] }));
    if (kind === 'symlink-receipt') { await fs.rename(f.receiptFile, `${f.receiptFile}.saved`); await fs.symlink(`${f.receiptFile}.saved`, f.receiptFile); }
    const expected = kind === 'missing-receipt' ? 'ENOENT'
      : kind === 'active-owner' || kind === 'unverifiable-owner' ? 'bundle_upgrade_owner_active'
        : kind === 'provider-writer' ? 'bundle_recovery_exit_unverified' : 'bundle_task_stop_unverified';
    await expect(recoverStoppedBundleManagedTasks(f)).rejects.toMatchObject({ code: expected });
    expect(await fs.readFile(f.ledgerFile, 'utf8')).toBe(f.before);
  });
}

test('cold recovery keeps released native proofs in their shards and releases an aged inline proof shard-first', async () => {
  const f = await fixture();
  const proof = index => {
    const task = { ...createManagedTaskRecord({ idempotencyKey: `native-${index}`, rootSessionId: `ses_proof_${index}`, parentTaskId: null, directory: f.running.directory,
      mode: 'orchestrator', providerId: 'openai', modelId: 'fixture', agent: 'fixer', variant: null, label: 'Native', prompt: `Fix ${index}. ${'Context. '.repeat(32)}`,
      taskId: `dvr_task_native_${index}`, sequence: 100 + index, createdAt: 1, timeoutAt: null, attempt: 1, priorTaskId: null, executionKind: 'start', executionBackend: 'native-job' }),
      childSessionId: `ses_proof_child_${index}`, leaseToken: `dvr_lease_proof_${index}`, status: 'failed', startedAt: 1, finishedAt: 2, failureReason: 'failed', partial: true,
      nativeJobSegments: [{ jobID: `dvr_job_${index}`, notificationID: `msg_notice_${index}`, messageID: `msg_prompt_${index}`, state: 'accepted', completion: 'done' }] };
    return { task, envelope: { ...createManagedTaskResultEnvelope(task, { sequence: 100 + index, createdAt: 2, resumable: true }), action: 'abandon', acknowledgedAt: 2 } };
  };
  const released = compactManagedOrchestrationState({ version: 1, tasks: [proof(1).task], resultEnvelopes: [proof(1).envelope] }, { now: 30 * 24 * 60 * 60 * 1000 }).state;
  const proofDirectory = path.join(path.dirname(f.ledgerFile), MANAGED_NATIVE_JOB_PROOF_DIRECTORY);
  const releasedShard = managedNativeJobProofShard(released.tasks[0].taskId);
  await fs.mkdir(proofDirectory, { recursive: true });
  await fs.writeFile(path.join(proofDirectory, `${releasedShard}.json`), encodeManagedNativeJobProofShard(releasedShard, [{ task: released.tasks[0], envelope: released.resultEnvelopes[0] }]));
  const inline = proof(2), original = JSON.parse(f.before);
  await fs.writeFile(f.ledgerFile, JSON.stringify({ ...original, tasks: [...original.tasks, inline.task], resultEnvelopes: [inline.envelope] }));
  expect(await recoverStoppedBundleManagedTasks(f)).toEqual({ status: 'recovered' });
  const saved = await f.read();
  expect(saved.tasks.map(task => task.taskId)).not.toContain(inline.task.taskId);
  expect(saved.tasks.find(task => task.taskId === f.running.taskId)?.status).toBe('interrupted');
  const proofs = [];
  for (const name of await fs.readdir(proofDirectory)) proofs.push(...decodeManagedNativeJobProofShard(JSON.parse(await fs.readFile(path.join(proofDirectory, name), 'utf8')), name.slice(0, 2)));
  expect(proofs.map(entry => entry.task.taskId).sort()).toEqual([released.tasks[0].taskId, inline.task.taskId].sort());
  expect(proofs.find(entry => entry.task.taskId === released.tasks[0].taskId)).toEqual({ task: released.tasks[0], envelope: released.resultEnvelopes[0] });
});
