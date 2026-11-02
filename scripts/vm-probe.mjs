// Minimal codex app-server websocket probe.
// usage: CODEX_WS_TOKEN=123456 [CX_FULL=1] node scripts/vm-probe.mjs <auth|exec [ps-command]|turn>
const URL_ = process.env.CX_URL ?? "ws://10.211.55.3:4500";
const TOKEN = process.env.CODEX_WS_TOKEN;
const mode = process.argv[2] ?? "exec";
const log = (...a) => console.log(new Date().toISOString().slice(11, 23), ...a);

function connect(token) {
  return new Promise((resolve, reject) => {
    const opts = token ? { headers: { Authorization: `Bearer ${token}` } } : {};
    const ws = new WebSocket(URL_, opts);
    const t = setTimeout(() => reject(new Error("connect timeout")), 8000);
    ws.onopen = () => { clearTimeout(t); resolve(ws); };
    ws.onerror = (e) => { clearTimeout(t); reject(new Error("ws error: " + (e.message ?? e.error?.message ?? "unknown"))); };
  });
}

function rpc(ws) {
  let id = 0;
  const pending = new Map();
  const listeners = [];
  ws.onmessage = (ev) => {
    const msg = JSON.parse(ev.data);
    if (msg.id !== undefined && pending.has(msg.id) && !msg.method) {
      const { resolve, reject } = pending.get(msg.id);
      pending.delete(msg.id);
      msg.error ? reject(new Error(JSON.stringify(msg.error))) : resolve(msg.result);
    } else {
      for (const l of listeners) l(msg);
    }
  };
  return {
    call: (method, params) => new Promise((resolve, reject) => {
      const myId = ++id;
      pending.set(myId, { resolve, reject });
      ws.send(JSON.stringify({ id: myId, method, params }));
    }),
    notify: (method, params) => ws.send(JSON.stringify({ method, params })),
    respond: (id, result) => ws.send(JSON.stringify({ id, result })),
    on: (fn) => listeners.push(fn),
  };
}

async function handshake() {
  const ws = await connect(TOKEN);
  const c = rpc(ws);
  const init = await c.call("initialize", {
    clientInfo: { name: "gpui-box-probe", title: null, version: "0.0.1" },
    capabilities: null,
  });
  c.notify("initialized", {});
  log("initialize ->", JSON.stringify(init));
  return { ws, c };
}

if (mode === "auth") {
  for (const [label, tok] of [["no token", undefined], ["wrong token", "000000"], ["right token", TOKEN]]) {
    try { const ws = await connect(tok); log(label, "=> OPEN"); ws.close(); }
    catch (e) { log(label, "=> FAIL", e.message); }
  }
  process.exit(0);
}

const { ws, c } = await handshake();

if (mode === "rpc") {
  const r = await c.call(process.argv[3], JSON.parse(process.argv[4] ?? "{}"));
  ws.close();
  process.stdout.write(JSON.stringify(r, null, 2) + "\n", () => process.exit(0));
}

if (mode === "exec") {
  const ps = process.argv[3] ?? "whoami; hostname; Get-ChildItem \\\\Mac\\Home | Select-Object -First 5 -ExpandProperty Name";
  const r = await c.call("command/exec", {
    command: ["powershell.exe", "-NoProfile", "-Command", ps],
    timeoutMs: Number(process.env.CX_TIMEOUT ?? 30000),
    sandboxPolicy: process.env.CX_FULL ? { type: "dangerFullAccess" } : { type: "readOnly", networkAccess: false },
  });
  log("command/exec ->", JSON.stringify(r, null, 2));
  ws.close();
  process.exit(0);
}

if (mode === "turn") {
  const text = (t) => [{ type: "text", text: t, text_elements: [] }];
  let threadId;
  let followup = process.env.CX_FOLLOWUP;
  c.on(async (m) => {
    if (m.method === "item/completed") {
      const it = m.params.item;
      if (it.type === "commandExecution") log("CMD", JSON.stringify(it.command), "exit", it.exitCode, "\n" + (it.aggregatedOutput ?? "").trim());
      else if (it.type === "agentMessage") log("AGENT:", it.text);
      else log("item", it.type);
    } else if (m.method === "turn/completed") {
      log("turn/completed", JSON.stringify(m.params.turn?.status), m.params.turn?.error ? JSON.stringify(m.params.turn.error) : "");
      if (followup) {
        log("FOLLOWUP (same thread):", followup);
        const t = followup; followup = undefined;
        await c.call("turn/start", { threadId, input: text(t) });
      } else { ws.close(); process.exit(0); }
    } else if (m.method === "error") {
      log("ERROR", JSON.stringify(m.params));
    } else if (m.method === "item/tool/requestUserInput") {
      // Codex asking the client a question mid-turn.
      const answers = {};
      for (const q of m.params.questions) {
        log("CODEX ASKS:", JSON.stringify({ id: q.id, header: q.header, question: q.question, options: q.options?.map((o) => o.label) }));
        answers[q.id] = { answers: [process.env.CX_ANSWER ?? "no answer configured"] };
      }
      log("ANSWERING:", JSON.stringify(answers));
      c.respond(m.id, { answers });
    } else if (m.id !== undefined && m.method) {
      log("server request (declining):", m.method);
      c.respond(m.id, { decision: "decline" });
    }
  });
  const th = await c.call("thread/start", {
    cwd: process.env.CX_CWD ?? null,
    approvalPolicy: "never",
    sandbox: process.env.CX_SANDBOX_MODE ?? "read-only",
    config: process.env.CX_CONFIG ? JSON.parse(process.env.CX_CONFIG) : null,
    ephemeral: true,
  });
  threadId = th.thread.id;
  log("thread/start ->", th.thread?.id, "cwd", th.cwd, "model", th.model, "sandbox", JSON.stringify(th.sandbox));
  await c.call("turn/start", {
    threadId,
    input: text(process.env.CX_PROMPT ?? "Run these and report the raw outputs, nothing else: `whoami`, `hostname`, and list the first 5 entries of \\\\Mac\\Home."),
  });
  setTimeout(() => { log("turn timeout"); process.exit(1); }, 300000);
}
