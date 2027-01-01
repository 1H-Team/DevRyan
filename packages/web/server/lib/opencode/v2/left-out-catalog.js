/**
 * Agents and models for a project that is not open because of its own files. The app cannot load without these two
 * lists, and then nobody could read the reason or add another project. So they come from the first open location,
 * the one the runtime was made for, and so does what a request asks without naming a project. Everything else about
 * the project, and every session, stays refused.
 */
export const orOpenCatalog = async (getNativeRuntimeOwner, directory, read) => {
  try {
    return await read(directory);
  } catch (error) {
    if (error?.code !== 'native_project_left_out') throw error;
    const open = getNativeRuntimeOwner?.()?.getConfigurationSnapshot?.()?.locations?.[0]?.directory;
    if (!open || open === directory) throw error;
    return read(open);
  }
};
