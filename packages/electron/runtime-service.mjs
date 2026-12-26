// The data root's owner lock belongs to the server package
// (web/server/lib/edge/DOCUMENTATION.md). By name: bundle-main.mjs keeps that
// package external, and Bun loses an `export *` from an external module.
export {
  RuntimeServiceError,
  createRuntimeServiceCoordinator,
  readRuntimeProcessStartIdentity,
  readRuntimeServiceOwner,
  runtimeServiceOwnerPath,
  waitForRuntimeServiceOwnerStopped,
} from '@devryan/web/server/lib/edge/data-root-owner.js';
