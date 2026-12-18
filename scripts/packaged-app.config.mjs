// Packaged macOS app content and size limits, enforced by check-packaged-app.mjs
// from electron-builder's afterPack hook and by `bun run app:check`.
export default {
  schemaVersion: 1,
  // Resources-relative paths. app.asar entries are checked as `app.asar/<path>`;
  // entries marked unpacked are checked where they live, under app.asar.unpacked.
  forbidden: [
    { id: 'source-map', pattern: /\.map$/ },
    { id: 'test-file', pattern: /(?:^|\/)(?:[^/]+\.(?:test|spec)\.[^/]+|__tests__\/.*)$/ },
    // Electron's Node refuses type stripping under node_modules and Bun cannot read
    // inside app.asar; the runtime-host sources are compiled into revert-runtime.
    { id: 'typescript-source', pattern: /\.(?:ts|tsx|mts|cts)$/ },
    // Native modules load their compiled .node; sources and objects only build it.
    { id: 'native-build-leftover', pattern: /(?:\.(?:c|cc|cpp|h|hpp)|\/build\/Release\/obj\/.*)$/ },
    // Rust sources never ship: the ledger core runs as its built WebAssembly
    // module (harness-runtime/lib/native/ledger-core.wasm), its crate stays out,
    // and of the native ledger workspace (harness-runtime/native/ledger) only its
    // built binary ships, from harness-runtime/lib/native (required below).
    { id: 'rust-source', pattern: /(?:\.rs|(?:^|\/)(?:Cargo\.toml|Cargo\.lock|rust-toolchain(?:\.toml)?))$/ },
    // The ledger-core crate folder, the native ledger workspace, or a Cargo build directory (a `target/` holding a
    // profile or a target triple) under a first-party package. A source folder that is
    // merely named `target` is not one.
    { id: 'rust-build-leftover', pattern: /\/node_modules\/@devryan\/(?:harness-runtime\/native\/ledger(?:-core)?\/|[^/]+\/(?:.*\/)?target\/(?:release|debug|wasm32-[^/]+|[a-z0-9_]+-[a-z0-9_]+-[a-z0-9_-]+)\/)/ },
    // npm's lifecycle runner (@opencode/util → @npmcli/arborist) depends on node-gyp,
    // but the app never builds addons and gyp's Python cannot read inside app.asar.
    { id: 'build-tool', pattern: /\/node_modules\/node-gyp\// },
    // OpenCode 2.6's machine transport (@number0/iroh, a 12 MB native) is required
    // lazily by core's machine pairing only, which the DevRyan host never starts.
    { id: 'machine-transport', pattern: /\/node_modules\/@number0\// },
    { id: 'linux-prebuild', pattern: /\/prebuilds\/linux-/ },
    // A function rule gets the app's arch. build.files keeps only the target's own
    // platform packages and prebuilds; Windows ones stay for the Windows preview.
    { id: 'foreign-native', pattern: ({ arch }) => new RegExp(
      `(?:/node_modules/(?:@[^/]+/)?(?:[^/]*-)?|/(?:prebuilds|bin)/)(?:darwin-${arch === 'arm64' ? 'x64' : 'arm64'}(?:-[^/]*)?|win32-[^/]+)/`) },
    // Only the listed shell files are packed; a platform `files` list makes
    // electron-builder pack the whole packages/electron directory instead.
    { id: 'shell-source-tree', pattern: /^app\.asar\/(?:resources|scripts|tests)\// },
    // main.mjs serves Resources/web-dist (DEVRYAN_DIST_DIR) only.
    { id: 'duplicate-web-dist', pattern: /^app\.asar(?:\.unpacked)?\/node_modules\/@devryan\/web\/dist\// },
    // The server runs executables from Resources/revert-runtime only; runtime/ holds
    // the platform builds and their reviewed build inputs.
    { id: 'duplicate-native-runtime', pattern: /^app\.asar(?:\.unpacked)?\/node_modules\/@devryan\/web\/runtime\// },
  ],
  // Resources-relative files the app cannot run without. The ledger's text diff
  // is the Rust core only (harness-runtime/lib/ledger-core.js): without its
  // module and provenance, unpacked beside the loader, every publication fails.
  // The ledger itself runs in devryan-ledger (plan package X2b, no fallback):
  // without the binary and its provenance, unpacked beside the host module
  // (`node scripts/build-ledger-native.mjs --package` writes both), every
  // ledger call fails with ledger_native_missing or ledger_native_provenance.
  required: [
    { id: 'ledger-core-module', path: 'app.asar.unpacked/node_modules/@devryan/harness-runtime/lib/native/ledger-core.wasm' },
    { id: 'ledger-core-provenance', path: 'app.asar.unpacked/node_modules/@devryan/harness-runtime/lib/native/ledger-core.json' },
    { id: 'ledger-native-binary', path: 'app.asar.unpacked/node_modules/@devryan/harness-runtime/lib/native/devryan-ledger' },
    { id: 'ledger-native-provenance', path: 'app.asar.unpacked/node_modules/@devryan/harness-runtime/lib/native/devryan-ledger.json' },
    // The web server listens only behind devryan-edge (X4b, no direct listen):
    // without the binary and its provenance, unpacked beside the server's edge
    // module (`node scripts/ensure-edge-native.mjs --package` writes both), every
    // start fails with edge_native_missing or edge_native_provenance.
    { id: 'edge-native-binary', path: 'app.asar.unpacked/node_modules/@devryan/web/server/lib/edge/native/devryan-edge' },
    { id: 'edge-native-provenance', path: 'app.asar.unpacked/node_modules/@devryan/web/server/lib/edge/native/devryan-edge.json' },
  ],
  // Apparent bytes of the local 2.1.10 arm64 build, before the content cleanup.
  // Frozen: a ceiling may never exceed it.
  baseline: {
    resourcesBytes: 1_128_986_428,
    asarBytes: 321_006_160,
    unpackedBytes: 225_272_180,
  },
  // Lower these when the app shrinks; never raise them. Measured 795,714,816 /
  // 157,426,094 / 55,580,490 on the 2.1.11 build without other targets' natives;
  // each carries under 5% headroom.
  ceiling: {
    resourcesBytes: 835_000_000,
    asarBytes: 160_000_000,
    unpackedBytes: 58_000_000,
  },
};
