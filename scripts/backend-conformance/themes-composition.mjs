// The `themes` group's dependencies as the server composes them (BH14). The registrar
// (registerSettingsUtilityRoutes in lib/opencode/core-routes.js, a group file only inside that function:
// groups.mjs `spans`) is handed `{ readCustomThemesFromDisk }` by the feature routes, which take it from
// application.js:
//
//   DEVRYAN_USER_CONFIG_ROOT   selectedRuntimeBundle?.descriptor.launch.webConfigDirectory
//                              ?? resolveDevRyanDataRoot({ env: {} }), evaluated once when the server composes:
//                              without a runtime bundle binding (the launcher's initializeRuntimeBundleBinding
//                              never runs in a harness process, so the server's own binding module answers
//                              null) it is <HOME>/.config/devryan, or <HOME>/.config/openchamber while that
//                              legacy folder still holds the data (a real folder, or a link that does not
//                              resolve to the DevRyan root), under the HOME the harness gives the arm.
//   DEVRYAN_USER_THEMES_DIR    path.join(DEVRYAN_USER_CONFIG_ROOT, 'themes')
//   MAX_THEME_JSON_BYTES       512 * 1024
//   themeRuntime               createThemeRuntime({ fsPromises, path, themesDir, maxThemeJsonBytes, logger: console })
//   readCustomThemesFromDisk   (...args) => themeRuntime.readCustomThemesFromDisk(...args)
//
// Each statement is re-stated here and pinned by its printed text (themes-seams.mjs). Nothing else of the
// server is replaced. The logger is the console: its warnings are the host's output, which no row compares.
import fs from 'node:fs';
import path from 'node:path';
import { pathToFileURL } from 'node:url';
import { SERVER_ROOT, importFromServer } from './edge.mjs';

const fromServer = (relative) => import(pathToFileURL(path.join(SERVER_ROOT, relative)).href);
const [{ createThemeRuntime }, { selectedRuntimeBundle }, { resolveDevRyanDataRoot }] = await Promise.all([
  fromServer('lib/opencode/theme-runtime.js'),
  fromServer('lib/opencode/runtime-host/runtime-bundle-binding.js'),
  importFromServer('@devryan/shared-runtime/node/data-root.js'),
]);

/** The registrar's dependencies (groups.mjs `themes.dependencies`), composed when the host starts. */
export function themesDependencies() {
  // application.js
  const fsPromises = fs.promises;
  const DEVRYAN_USER_CONFIG_ROOT = selectedRuntimeBundle?.descriptor.launch.webConfigDirectory ?? resolveDevRyanDataRoot({ env: {} });
  const DEVRYAN_USER_THEMES_DIR = path.join(DEVRYAN_USER_CONFIG_ROOT, 'themes');
  const MAX_THEME_JSON_BYTES = 512 * 1024;
  const themeRuntime = createThemeRuntime({
    fsPromises,
    path,
    themesDir: DEVRYAN_USER_THEMES_DIR,
    maxThemeJsonBytes: MAX_THEME_JSON_BYTES,
    logger: console,
  });
  const readCustomThemesFromDisk = (...args) => themeRuntime.readCustomThemesFromDisk(...args);
  // lib/opencode/feature-routes-runtime.js registerRoutes: registerSettingsUtilityRoutes(app, { readCustomThemesFromDisk })
  return { readCustomThemesFromDisk };
}
