// Stdout is the controller's JSON-lines protocol, and the host ends the
// controller at the first line that is not. Every console write goes to stderr
// instead: Effect's default logger (what a fiber without a logger layer uses,
// such as the server package's request fibers) and dependencies that call
// `console` themselves. Protocol replies use `process.stdout.write`.
Object.assign(console, new console.Console({ stdout: process.stderr, stderr: process.stderr }));
