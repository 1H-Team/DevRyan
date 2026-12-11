// Harness-owned module the replayer's load-call toy imports (client conformance
// harness, package C23), as the permission store's port modules import the
// directory store, which calls the API client while it loads: it reads a
// member of the toy's client port while it loads, before the toy's own body
// starts. That read is this module's, no load call of the toy's; a replay
// answers it from the real client. Product code never imports it.
import { client } from './toy-loaded-host.mjs';

export const peerAtLoad = client.other();
