// What the edge does on a remote (remote.rs): this text runs there with its
// Node.js or Bun, and the wish comes on stdin. It finds the DevRyan server that
// belongs to this saved remote, starts it, or stops it, and prints one line.
// It installs nothing. The key that proves the server is ours stays in a
// private file on the remote and is never printed. There is no single quote
// in this file: the shell that starts it needs them.
const HEX = /^[a-f0-9]{64}$/;
const say = (value) => process.stdout.write(`\ndevryan-ssh:${JSON.stringify(value)}\n`);

async function run() {
  const modules = ["crypto", "fs", "os", "path", "child_process"].map((name) => import(`node:${name}`));
  const [crypto, fs, os, path, { spawn, spawnSync }] = await Promise.all(modules);
  const wish = JSON.parse(fs.readFileSync(0, "utf8"));
  const name = `${crypto.createHash("sha256").update(wish.id).digest("hex")}.key`;
  const [canonical, legacy] = ["devryan", "openchamber"].map((dir) => path.join(os.homedir(), ".config", dir, "ssh-managed", name));
  // A key made under the old name still belongs to a server that may be running.
  const file = fs.lstatSync(legacy, { throwIfNoEntry: false })?.isFile() ? legacy : canonical;
  const readKey = () => {
    const handle = fs.openSync(file, fs.constants.O_RDONLY | fs.constants.O_NOFOLLOW);
    try {
      const stat = fs.fstatSync(handle);
      const key = fs.readFileSync(handle, "utf8");
      if (!stat.isFile() || (stat.mode & 0o077) || stat.uid !== process.getuid() || !HEX.test(key)) throw new Error("owner file");
      return key;
    } finally { fs.closeSync(handle); }
  };
  const sign = (key, claim) => crypto.createHmac("sha256", Buffer.from(key, "hex")).update(JSON.stringify(claim)).digest();
  const at = `http://127.0.0.1:${wish.port}/health`;
  const installed = () => {
    const { stdout } = spawnSync("devryan", ["--version"], { encoding: "utf8", timeout: 15000, stdio: ["ignore", "pipe", "ignore"] });
    return /\d+\.\d+\.\d+[\w.+-]*/.exec(stdout || "")?.[0] ?? null;
  };

  /** The server on the port: null when nothing listens, false when it is not provably ours. */
  const identify = async () => {
    const nonce = crypto.randomBytes(32).toString("hex");
    let response;
    try { response = await fetch(`${at}?sshChallenge=${nonce}`, { signal: AbortSignal.timeout(3000), redirect: "error" }); } catch (error) {
      return [error.code, error.cause?.code].some((code) => code === "ECONNREFUSED" || code === "ConnectionRefused") ? null : false;
    }
    try {
      const chunks = [];
      let size = 0;
      for await (const chunk of response.body) {
        size += chunk.length;
        if (size > 64 * 1024) return false;
        chunks.push(chunk);
      }
      const found = JSON.parse(Buffer.concat(chunks).toString("utf8")).sshManaged;
      const claim = { protocol: 1, id: wish.id, version: found.version, runtimeInstanceId: found.runtimeInstanceId, host: "127.0.0.1", port: wish.port, nonce };
      return HEX.test(found.proof) && crypto.timingSafeEqual(sign(readKey(), claim), Buffer.from(found.proof, "hex")) ? found : false;
    } catch { return false; }
  };

  const stop = async (found) => {
    const claim = { action: "shutdown", id: wish.id, runtimeInstanceId: found.runtimeInstanceId, port: wish.port, at: Date.now(), nonce: crypto.randomBytes(32).toString("hex") };
    const proof = sign(readKey(), claim).toString("hex");
    await fetch(`${at}/ssh-shutdown`, { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify({ ...claim, proof }), signal: AbortSignal.timeout(3000) });
    for (let waited = 0; waited < 40; waited += 1) {
      if (await identify() === null) return true;
      await new Promise((resolve) => setTimeout(resolve, 250));
    }
    return false;
  };

  const found = await identify();
  if (wish.action === "stop") return { state: found && await stop(found) ? "stopped" : "not_ours" };
  if (found === false) return { state: "not_ours" };
  if (found?.version === wish.version) return { state: "ready" };
  const version = installed();
  if (version !== wish.version) return { state: "not_installed", installed: version };
  if (wish.action === "find") return { state: "absent" };

  // An older server of ours, and the version we need is there: it takes its place.
  if (found && !await stop(found)) return { state: "failed" };
  fs.mkdirSync(path.dirname(file), { recursive: true, mode: 0o700 });
  try { fs.writeFileSync(file, crypto.randomBytes(32).toString("hex"), { flag: "wx", mode: 0o600 }); } catch (error) { if (error.code !== "EEXIST") throw error; }
  const child = spawn("devryan", ["serve", "--hostname", "127.0.0.1", "--port", String(wish.port)], {
    env: { ...process.env, DEVRYAN_RUNTIME: "ssh-remote", DEVRYAN_SSH_INSTANCE_ID: wish.id, DEVRYAN_SSH_OWNER_TOKEN: readKey(),
      ...(wish.password ? { DEVRYAN_UI_PASSWORD: wish.password } : {}) },
    stdio: "ignore",
  });
  const code = await new Promise((resolve) => { child.once("error", () => resolve(1)); child.once("close", resolve); });
  return { state: code === 0 && (await identify())?.version === wish.version ? "started" : "failed" };
}

if (!["linux", "darwin"].includes(process.platform)) say({ state: "platform" });
else run().then(say, () => say({ state: "failed" }));
