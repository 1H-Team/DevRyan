#!/usr/bin/env node
// Writes the schedule normalization's tables and vectors as the server's runtime, Electron's Node (from any other Node
// this script runs itself again there; scripts/ledger-native/reference-runtime.mjs), and its packages give them,
// so the Rust port (src/zones.rs, src/cron.rs, src/tasks.rs) is held to them (tests/schedule_vectors.rs):
//
//   - src/zones.txt: every time zone name `new Intl.DateTimeFormat('en-US', { timeZone }).format()` accepts (luxon
//     3.7.2 `IANAZone.isValidZone`), lower-cased (V8 takes them in any case): the candidates are this system's tzdata
//     (/usr/share/zoneinfo, its tzdata.zi links), `Intl.supportedValuesOf('timeZone')`, every name of three capital
//     letters, and ICU's SystemV and legacy names;
//   - tests/schedule-vectors.json: `zones` (a name or offset, valid), `dates` (a `once` date, valid: luxon's
//     `DateTime.fromISO(date, { zone: 'UTC' })` round trip), `crons` (an expression, a zone, valid: cron-parser
//     4.9.0 `parseExpression(expr, { tz, currentDate: new Date() }).next()` does not throw).
//
//   node generate-schedule-vectors.mjs [--check]
//
// `--check` compares with the tracked files instead of writing them (exit 1 on a difference).
import fs from 'node:fs';
import { createRequire } from 'node:module';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { electronNodeRelaunch } from '../../../../../scripts/ledger-native/reference-runtime.mjs';

const relaunched = electronNodeRelaunch(fileURLToPath(import.meta.url));
if (relaunched !== null) process.exit(relaunched);

const HERE = path.dirname(fileURLToPath(import.meta.url));
const ROOT = path.resolve(HERE, '../../../../..');
const requireWeb = createRequire(path.join(ROOT, 'packages/web/server/lib/projects/project-config.js'));
const { DateTime, IANAZone } = requireWeb('luxon');
const parser = requireWeb('cron-parser');

const ZONES_FILE = path.join(HERE, '..', 'src', 'zones.txt');
const VECTORS_FILE = path.join(HERE, 'schedule-vectors.json');

const valid = (zone) => IANAZone.isValidZone(zone);

function zoneNames() {
  const candidates = new Set(Intl.supportedValuesOf('timeZone'));
  const walk = (dir, prefix) => {
    let entries = [];
    try { entries = fs.readdirSync(dir, { withFileTypes: true }); } catch { return; }
    for (const entry of entries) {
      const name = prefix ? `${prefix}/${entry.name}` : entry.name;
      if (entry.isDirectory()) walk(path.join(dir, entry.name), name);
      else candidates.add(name);
    }
  };
  walk('/usr/share/zoneinfo', '');
  try {
    for (const line of fs.readFileSync('/usr/share/zoneinfo/tzdata.zi', 'utf8').split('\n')) {
      const fields = line.trim().split(/\s+/);
      if (fields[0] === 'L' && fields[2]) { candidates.add(fields[1]); candidates.add(fields[2]); }
      if (fields[0] === 'Z' && fields[1]) candidates.add(fields[1]);
    }
  } catch { /* no tzdata.zi */ }
  const letters = 'ABCDEFGHIJKLMNOPQRSTUVWXYZ';
  for (const a of letters) for (const b of letters) for (const c of letters) candidates.add(a + b + c);
  for (const name of ['AST4', 'AST4ADT', 'CST6', 'CST6CDT', 'EST5', 'EST5EDT', 'HST10', 'MST7', 'MST7MDT', 'PST8', 'PST8PDT', 'YST9', 'YST9YDT']) candidates.add(`SystemV/${name}`);
  for (const name of ['US/Pacific-New', 'Etc/Unknown', 'Factory', 'GMT0', 'Etc/GMT0', 'Etc/GMT-0', 'Etc/GMT+0', 'Etc/UCT', 'Etc/Universal', 'Etc/Zulu', 'Etc/Greenwich', 'Asia/Riyadh87', 'Asia/Riyadh88', 'Asia/Riyadh89', 'Mideast/Riyadh87', 'Mideast/Riyadh88', 'Mideast/Riyadh89']) candidates.add(name);
  for (let hour = -14; hour <= 14; hour += 1) { candidates.add(`Etc/GMT${hour >= 0 ? '+' : ''}${hour}`); candidates.add(`GMT${hour >= 0 ? '+' : ''}${hour}`); }
  return [...new Set([...candidates].filter((name) => !name.includes('.') && valid(name)).map((name) => name.toLowerCase()))].sort();
}

const ZONE_CASES = [
  'UTC', 'utc', 'Utc', 'Etc/UTC', 'GMT', 'US/Pacific', 'us/pacific', 'US/PACIFIC', 'America/New_York', 'america/new_york', 'Asia/Calcutta',
  'Asia/Kolkata', 'Europe/Kyiv', 'Pacific/Kanton', 'America/Ciudad_Juarez', 'EST', 'EST5EDT', 'PST8PDT', 'CET', 'ROC', 'UCT', 'Zulu', 'IST', 'PST',
  'SystemV/AST4', 'US/Pacific-New', 'America/Argentina/ComodRivadavia', 'Etc/GMT+5', 'Etc/GMT-14', 'Etc/GMT+13', 'Etc/GMT+14', 'GMT0', 'GMT+0',
  'Mars/Phobos', 'Etc/Unknown', 'Factory', 'local', 'system', ' UTC', 'UTC ', '', 'Europe/', '/UTC', 'America//New_York', 'Ameriça/New_York',
  '+05:00', '+0500', '+05', '-00:00', '+00:00', '+5', '+05:3', '+24:00', '+23:59', '-23:59', '+05:30:00', '+05:60', '−05:00', '−05',
  '-05', '-0559', '+055', '05:00', 'Z', 'z', '+05:00Z', 'GMT+5', 'UTC+5', 'utc+05:00', 'Etc/GMT+5:30', 'Asia/Riyadh87', 'Mideast/Riyadh89',
];

const DATE_CASES = [
  '2026-01-01', '2026-02-28', '2026-02-29', '2028-02-29', '2100-02-29', '2000-02-29', '1900-02-29', '2026-04-31', '2026-04-30', '2026-13-01',
  '2026-00-10', '2026-12-00', '2026-12-31', '2026-12-32', '0000-01-01', '0001-01-01', '9999-12-31', '1970-01-01', '1969-12-31', '0099-06-15',
  '1582-10-10', '2026-06-15',
];

const CRON_CASES = [
  '* * * * *', '0 0 * * *', '*/5 * * * *', '0 9 * * 1-5', '0 0 1 1 *', '0 0 29 2 *', '0 0 30 2 *', '0 0 31 4 *', '0 0 31 2,4 *', '0 0 L * *',
  '0 0 L 2 *', '0 0 * * 5L', '0 0 * * L', '0 0 * * 5#2', '0 0 * * 5#6', '0 0 * * 5#1,2', '0 0 * * 1-5#2', '0 0 * * 5/2#2', '0 0 * * 5#2#3',
  '* * * * * *', '0 0 0 * * *', '59 59 23 31 12 *', '* * * * * * *', '', ' ', '@daily', '@hourly', '@weekly', '@monthly', '@yearly', '@annually',
  '@reboot', 'constructor', '__proto__', 'toString', 'hasOwnProperty', '60 * * * *', '* 24 * * *', '* * 32 * *', '* * 0 * *', '* * * 13 *',
  '* * * 0 *', '* * * * 8', '* * * * 7', '* * * * 0-7', '* * * jan-mar *', '* * * JAN *', '* * * jan,feb *', '* * * * mon-fri', '* * * * MON',
  '* * * janu *', '* * * * sun-sat', '* * * * sat-sun', '*/0 * * * *', '*/60 * * * *', '/5 * * * *', '5/ * * * *', '5/15 * * * *', '5-10/2 * * * *',
  '1-2-3 * * * *', '10-5 * * * *', '5- * * * *', '-5 * * * *', '- * * * *', '1,,2 * * * *', ',1 * * * *', '1, * * * *', '** * * * *', '*-5 * * * *',
  '? * * * *', '* * ? * *', '* * * * ?', '* * ?? * *', '0x10 * * * *', '1e1 * * * *', '+5 * * * *', '5 5 5 5 5', '0 0 15 * 5', '0 0 1-31/2 2 *',
  '0 0 * * 0,7', '0 0 31 * *', '0 0 31 1,3 *', '0 0 30,31 2 *', '0 0 1,31 2 *', '0 0 L,1 2 *', '0 0 15L * *', '0 0 * * 7L', '0 0 * * 0L', '0 0 * * L5',
  '0 0 * * 5L,L', '0 0 * * 6#5', '0 0 * * 0#5', '0 0 29 2 1', '0 0 31 6 *', '0 0 31 11 *', '0 0 1 1 * extra', '0\t0 * * *', '0 0 * * *\n', '00 00 * * *',
  '007 * * * *', '5-5 * * * *', '59-0 * * * *', '0-59/61 * * * *', '0-59/59 * * * *', '* * * * 1/2', '* * * 2/5 *', '* * L/2 * *', '* * 1L * *',
  'L * * * *', '* L * * *', '# * * * *', '* * * * #', '* * * * 1#', '* * * * #1', 'a * * * *', '* * * * MONDAY', '* * * * mon,tue,wed', '* * * * 1-7',
  '0 0 * * 5#5', '0 12 * * 2#5', '0 0 31 12 *', '0 0 30 4,6,9,11 *', '0 0 31 4,6,9,11 *', '30 4 1,15 * 5', '0 0 1 * 1#1', '0 0 * 2 2#5', '0 0 29 2 *',
];
const CRON_ZONES = ['UTC', 'America/New_York', '+05:30', 'Asia/Kolkata'];

function cronValid(expression, tz) {
  try { parser.parseExpression(expression, { tz, currentDate: new Date() }).next(); return true; } catch { return false; }
}

function dateValid(date) {
  if (!/^\d{4}-\d{2}-\d{2}$/.test(date)) return false;
  const parsed = DateTime.fromISO(date, { zone: 'UTC' });
  return parsed.isValid && parsed.toFormat('yyyy-LL-dd') === date;
}

function build() {
  const zones = zoneNames();
  const vectors = {
    zones: ZONE_CASES.map((zone) => [zone, valid(zone)]),
    dates: DATE_CASES.map((date) => [date, dateValid(date)]),
    crons: CRON_CASES.flatMap((expression) => CRON_ZONES.map((tz) => [expression, tz, cronValid(expression, tz)])),
  };
  return { zonesText: `${zones.join('\n')}\n`, vectorsText: `${JSON.stringify(vectors, null, 1)}\n` };
}

const { zonesText, vectorsText } = build();
if (process.argv.includes('--check')) {
  const same = fs.readFileSync(ZONES_FILE, 'utf8') === zonesText && fs.readFileSync(VECTORS_FILE, 'utf8') === vectorsText;
  console.log(same ? 'the zone list and the schedule vectors are as tracked' : 'the zone list or the schedule vectors differ from the tracked files');
  process.exitCode = same ? 0 : 1;
} else {
  fs.writeFileSync(ZONES_FILE, zonesText);
  fs.writeFileSync(VECTORS_FILE, vectorsText);
  console.log(`wrote ${zonesText.split('\n').length - 1} zone names and the schedule vectors (Electron ${process.versions.electron}'s Node ${process.version})`);
}
