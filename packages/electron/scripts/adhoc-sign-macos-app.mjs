import { rename } from 'node:fs/promises'
import { readdirSync, rmSync } from "node:fs"
import { join } from "node:path"
import { spawnSync } from "node:child_process"
import { restoreRevertRuntimeExecutableModes, refreshSignedRevertDigests } from "../../../scripts/verify-revert-runtime-artifacts.mjs"
import { resolvePackagedMacArch, verifyPackagedNativeArtifacts } from "./packaged-native-modules.mjs"
import { assertPackagedApp } from "../../../scripts/check-packaged-app.mjs"
import { packagedLedgerPath, parseCodesignIdentity, refreshSignedLedgerProvenance } from "../../../scripts/ledger-native/packaged-ledger.mjs"
import { packagedEdgePath, refreshSignedEdgeProvenance } from "../../../scripts/edge-native/packaged-edge.mjs"

function run(command, args, options = {}) {
  const result = spawnSync(command, args, {
    stdio: "inherit",
    ...options,
  })

  if (result.error) {
    throw result.error
  }

  if (result.status !== 0) {
    throw new Error(`${command} ${args.join(" ")} failed with exit code ${result.status}`)
  }
}

function runOptional(command, args) {
  const result = spawnSync(command, args, { stdio: "inherit" })
  if (result.error) {
    console.warn(`[adhoc-sign] ${command} failed to start: ${result.error.message}`)
  }
}

function removeDsStoreFiles(directory) {
  for (const entry of readdirSync(directory, { withFileTypes: true })) {
    const path = join(directory, entry.name)
    if (entry.isDirectory()) {
      removeDsStoreFiles(path)
      continue
    }

    if (entry.name === ".DS_Store") {
      rmSync(path, { force: true })
    }
  }
}

export default async function adhocSignMacosApp(context) {
  if (context.electronPlatformName !== "darwin") {
    return
  }

  if (process.platform !== "darwin") {
    throw new Error("macOS app signing must run on macOS")
  }

  const appName = context.packager.appInfo.productFilename
  const appPath = join(context.appOutDir, `${appName}.app`)
  const runtimeServiceBridgePath = join(
    appPath,
    "Contents",
    "Resources",
    "native",
    "DevRyanRuntimeServiceControl.node",
  )

  console.log(`[adhoc-sign] Verifying packaged native artifacts in ${appPath}`)
  verifyPackagedNativeArtifacts(appPath, context.arch)

  console.log(`[adhoc-sign] Checking packaged content and size in ${appPath}`)
  await assertPackagedApp({ appPath, arch: resolvePackagedMacArch(context.arch) })

  const revert = await restoreRevertRuntimeExecutableModes({ directory: join(appPath, "Contents", "Resources", "revert-runtime"),
    arch: typeof context.arch === "string" ? context.arch : context.arch === 3 ? "arm64" : "x64" })

  console.log(`[adhoc-sign] Cleaning ${appPath}`)
  removeDsStoreFiles(appPath)

  console.log(`[adhoc-sign] Ad-hoc signing ${runtimeServiceBridgePath}`)
  run("codesign", ["--force", "--sign", "-", runtimeServiceBridgePath])

  // The reviewed vendor executables have immutable hashes and signatures.
  // Sign the Electron tree while this already verified payload is outside it,
  // then restore it before sealing the app resources.
  const runtimeRoot = join(appPath, "Contents", "Resources", "revert-runtime")
  const signingHold = join(context.appOutDir, `.${appName}-native-signing-${process.pid}`)
  await rename(runtimeRoot, signingHold)
  try {
    console.log(`[adhoc-sign] Ad-hoc signing ${appPath}`)
    run("codesign", ["--force", "--deep", "--sign", "-", appPath])
  } finally {
    await rename(signingHold, runtimeRoot)
  }
  const preserved = new Set([revert.native.reviewedAst?.path])
  for (const file of revert.manifest.files) {
    const target = join(revert.location, file.path)
    if ((file.mode & 0o111) && !preserved.has(target)) run("codesign", ["--force", "--sign", "-", target])
  }

  await refreshSignedRevertDigests(revert)

  // devryan-ledger, the product host's ledger process, is a Mach-O under
  // app.asar.unpacked that --deep does not sign: sign it, then rewrite the
  // size and SHA-256 its host checks against before starting it.
  const ledger = packagedLedgerPath(appPath)
  console.log(`[adhoc-sign] Ad-hoc signing ${ledger}`)
  run("codesign", ["--force", "--sign", "-", ledger])
  run("codesign", ["--verify", "--strict", ledger])
  const identity = spawnSync("codesign", ["-d", "--verbose=4", ledger], { encoding: "utf8" })
  if (identity.status !== 0) throw new Error(`codesign -d ${ledger} failed: ${identity.stderr}`)
  const provenance = refreshSignedLedgerProvenance(ledger, parseCodesignIdentity(identity.stderr))
  console.log(`[adhoc-sign] Rewrote ${ledger}.json (${provenance.bytes} bytes, sha256 ${provenance.sha256})`)

  // devryan-edge, which every server start runs in front of the server (X4b),
  // is a Mach-O under app.asar.unpacked too: sign it, then rewrite the size
  // and SHA-256 the server checks against before starting it.
  const edge = packagedEdgePath(appPath)
  console.log(`[adhoc-sign] Ad-hoc signing ${edge}`)
  run("codesign", ["--force", "--sign", "-", edge])
  run("codesign", ["--verify", "--strict", edge])
  const edgeIdentity = spawnSync("codesign", ["-d", "--verbose=4", edge], { encoding: "utf8" })
  if (edgeIdentity.status !== 0) throw new Error(`codesign -d ${edge} failed: ${edgeIdentity.stderr}`)
  const edgeProvenance = refreshSignedEdgeProvenance(edge, parseCodesignIdentity(edgeIdentity.stderr))
  console.log(`[adhoc-sign] Rewrote ${edge}.json (${edgeProvenance.bytes} bytes, sha256 ${edgeProvenance.sha256})`)
  // Updating signed executable digests and the native provenances changes resources; reseal the app only.
  run("codesign", ["--force", "--sign", "-", appPath])

  console.log(`[adhoc-sign] Verifying ${appPath}`)
  run("codesign", ["--verify", "--deep", "--strict", "--verbose=2", appPath])

  console.log(`[adhoc-sign] Running optional Gatekeeper assessment for ${appPath}`)
  runOptional("spctl", ["--assess", "--type", "execute", "--verbose", appPath])
}
