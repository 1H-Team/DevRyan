// First import of the server's entry. An app runs the server on the bundled
// controller as Bun with BUN_BE_BUN=1; Bun has read it by now, and a process
// the server starts must not inherit it: the controller itself, started as
// the OpenCode host, would come up as a plain Bun.
delete process.env.BUN_BE_BUN;
