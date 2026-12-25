import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { exportJWK, generateKeyPair, SignJWT } from "npm:jose@6.2.0";
import { endpoint } from "./_shared/api.ts";
import { token } from "./token/handler.ts";
import { polish } from "./polish/handler.ts";
import { prompt } from "./polish/prompts.ts";

const user = {
  sub: "60000000-1111-4000-a000-000000000000",
  role: "authenticated",
  is_anonymous: false,
};
const signer = await generateKeyPair("ES256");
const rotated = await generateKeyPair("ES256");
async function publicKeys(kid: string, pair: typeof signer) {
  const jwk = await exportJWK(pair.publicKey);
  return { keys: [{ ...jwk, kid, alg: "ES256", use: "sig" }] };
}
async function login(
  { claims = {}, kid = "current", key = signer, ...options }: {
    claims?: Record<string, unknown>;
    kid?: string;
    key?: typeof signer;
    issuer?: string;
    audience?: string;
    expires?: string;
  } = {},
) {
  const token = await new SignJWT({ ...user, ...claims })
    .setProtectedHeader({ alg: "ES256", kid })
    .setIssuer(options.issuer ?? "https://project.invalid/auth/v1")
    .setAudience(options.audience ?? "authenticated")
    .setExpirationTime(options.expires ?? "1h")
    .sign(key.privateKey);
  return `Bearer ${token}`;
}
const signedIn = await login();
const run = {
  run_id: "01945df2-4021-7ee1-8d00-71db772820cc",
  mode: "dictate",
  text: "  private input  ",
  context: {
    app_name: "Notes",
    window_title: "Ideas",
    before_cursor: "  Intro\n",
  },
  timings: { transcribe_ms: 17 },
};
const env: Record<string, string> = {
  SUPABASE_URL: "https://project.invalid",
  SUPABASE_SECRET_KEYS: JSON.stringify({ default: "fake-service" }),
  SUPABASE_JWKS: JSON.stringify(await publicKeys("current", signer)),
  OPENAI_API_KEY: "fake-openai",
};
const success = {
  status: "completed",
  output: [
    { type: "reasoning" },
    {
      type: "message",
      content: [{ type: "output_text", text: "Clean" }, {
        type: "output_text",
        text: ".",
      }],
    },
  ],
};
const model = "gpt-6-luna";
type Reply = () => Response | Promise<Response>;
type Call = {
  url: string;
  method: string;
  headers: Headers;
  body: ReturnType<typeof JSON.parse>;
};

async function invoke(action: typeof token | typeof polish, options: {
  body?: unknown;
  method?: string;
  auth?: string;
  published?: Reply;
  ai?: Reply;
  begin?: Reply;
  finish?: Reply;
} = {}) {
  const calls: Call[] = [];
  const deferred: Promise<unknown>[] = [];
  let saves = 0;
  const original = globalThis.fetch;
  globalThis.fetch = (input, init) => {
    const url = String(input);
    calls.push({
      url,
      method: init?.method ?? "GET",
      headers: new Headers(init?.headers),
      body: init?.body ? JSON.parse(String(init.body)) : null,
    });
    if (url.endsWith("/auth/v1/.well-known/jwks.json")) {
      return Promise.resolve(
        options.published?.() ?? Response.json({ keys: [] }),
      );
    }
    if (url.endsWith("/rpc/save_openai_call")) {
      const first = action === polish && saves++ === 0;
      const reply = first ? options.begin : options.finish;
      return Promise.resolve(reply?.() ?? Response.json(true));
    }
    return Promise.resolve(options.ai?.() ?? Response.json(success));
  };
  try {
    const {
      auth = signedIn,
      method = "POST",
      body = action === polish ? run : undefined,
    } = options;
    const request = new Request("https://function.invalid", {
      method,
      headers: auth
        ? { authorization: auth, "Content-Type": "application/json" }
        : {},
      body: method === "GET"
        ? undefined
        : typeof body === "string"
        ? body
        : JSON.stringify(body),
    });
    const response = await endpoint(
      action,
      (name) => env[name],
      (work) => deferred.push(work),
    )(request);
    const data = await response.json();
    // The text is already on its way here. The runtime finishes the rest afterwards.
    await Promise.all(deferred);
    return { status: response.status, data, calls };
  } finally {
    globalThis.fetch = original;
  }
}

// The fields the signed client already reads.
function oldFields(data: Record<string, unknown>) {
  const { server_timings: _, ...rest } = data;
  return rest;
}

function expectError(
  result: Awaited<ReturnType<typeof invoke>>,
  status: number,
  code: string,
) {
  assert.equal(result.status, status);
  const { message } = result.data.error;
  assert.match(message, /\.$/);
  assert.deepEqual(result.data, { error: { code, message } });
  assert.doesNotMatch(
    JSON.stringify(result.data),
    /fake-|private input|raw response/,
  );
}

Deno.test("token requests two hours of transcription with manual commits", async () => {
  const secret = {
    value: "fake-ephemeral",
    expires_at: Math.floor(Date.now() / 1000) + 7200,
  };
  const { status, data, calls } = await invoke(token, {
    ai: () =>
      Response.json({
        ...secret,
        session: { client_secret: { value: "fake-nested" } },
      }),
  });
  assert.equal(status, 200);
  assert.deepEqual(data, secret);
  assert.equal(calls.length, 2);
  assert.equal(calls[1].body.api_path, "realtime/client_secrets");
  assert.deepEqual(calls[1].body.request_body, calls[0].body);
  assert.deepEqual(calls[1].body.attempts[0].response, {
    expires_at: secret.expires_at,
    session: {},
  });
  assert.doesNotMatch(JSON.stringify(calls[1].body), /fake-/);
  assert.equal(calls[0].method, "POST");
  assert.equal(
    calls[0].url,
    "https://api.openai.com/v1/realtime/client_secrets",
  );
  assert.equal(calls[0].headers.get("authorization"), "Bearer fake-openai");
  assert.deepEqual(calls[0].body, {
    expires_after: { anchor: "created_at", seconds: 7200 },
    session: {
      type: "transcription",
      audio: {
        input: {
          format: { type: "audio/pcm", rate: 24000 },
          transcription: { model: "gpt-live-transcribe", delay: "low" },
          turn_detection: null,
        },
      },
    },
  });
});

Deno.test("polish persists input, uses the Rust settings and merges timings", async () => {
  const { status, data, calls } = await invoke(polish);
  assert.equal(status, 200);
  assert.deepEqual(oldFields(data), { text: "Clean.", model });
  assert.equal(calls.length, 3);
  const [start, ai, finish] = calls;
  assert.equal(
    start.url,
    "https://project.invalid/rest/v1/rpc/save_openai_call",
  );
  for (const call of [start, finish]) {
    assert.equal(call.headers.get("apikey"), "fake-service");
    assert.equal(call.headers.has("authorization"), false);
  }
  assert.equal(start.body.owner_id, user.sub);
  assert.equal(start.body.api_path, "responses");
  assert.deepEqual(start.body.request_body, ai.body);
  assert.deepEqual(start.body.attempts, []);
  assert.deepEqual(start.body.run, {
    run_id: run.run_id,
    run_mode: "dictate",
    source_text: run.text,
    app_name: "Notes",
    stages: run.timings,
  });
  assert.equal(ai.url, "https://api.openai.com/v1/responses");
  assert.deepEqual(ai.body, {
    model,
    instructions: prompt("dictate", "", {}).instructions,
    input:
      "<context>\napp: Notes\nwindow: Ideas\ntext before the cursor:\n  Intro\n\n</context>\n<transcript>\nprivate input\n</transcript>",
    reasoning: { effort: "none" },
    store: true,
  });
  assert.equal(finish.method, "POST");
  assert.equal(finish.url, start.url);
  const { polish_ms } = finish.body.run.stages;
  assert.ok(Number.isInteger(polish_ms) && polish_ms >= 0);
  assert.equal(finish.body.call_id, start.body.call_id);
  assert.deepEqual(finish.body.request_body, ai.body);
  const [attempt] = finish.body.attempts;
  assert.deepEqual(attempt.response, success);
  assert.equal(attempt.status, 200);
  assert.ok(attempt.elapsed_ms >= 0);
  assert.deepEqual(finish.body.run, {
    ...start.body.run,
    result: "Clean.",
    model_name: model,
    error_code: null,
    stages: {
      ...run.timings,
      polish_ms,
      server_timings: finish.body.run.stages.server_timings,
    },
  });
});

Deno.test("Rust prompt bytes and whitespace rules stay stable", async () => {
  // SHA-256 of the original Rust string values, including line breaks.
  const hash = (s: string) => createHash("sha256").update(s).digest("hex");
  const dictate = prompt("dictate", "\u0085hello \n", {
    window_title: "",
    before_cursor: " \t",
  });
  assert.equal(
    hash(dictate.instructions),
    "f2d514dea4cc33f4f4938f9feb5d0b091cdfb354e4f35c3f0c4fff830aa1887d",
  );
  assert.equal(dictate.input, "<transcript>\nhello\n</transcript>");
  assert.equal(
    prompt("dictate", "x", { app_name: "" }).input,
    "<context>\napp: \n</context>\n<transcript>\nx\n</transcript>",
  );
  const { calls, status } = await invoke(polish, {
    body: { ...run, mode: "spellcheck", text: "  A\r\nB " },
  });
  assert.equal(status, 200);
  assert.equal(
    hash(calls[1].body.instructions),
    "4100ecd387b3b572d2d481e8ebe949c4a8dda908153dc82a8610b3bdc44443e4",
  );
  assert.equal(calls[1].body.input, "<text>\n  A\r\nB \n</text>");
});

Deno.test("desktop spell check accepts app-only context and rejects blank selections", async () => {
  const body = {
    run_id: run.run_id,
    mode: "spellcheck",
    text: "  helo world\r\n",
    context: { app_name: "TextEdit" },
    timings: { focus_ready: 5, polish_sent: 5 },
  };
  const result = await invoke(polish, { body });
  assert.equal(result.status, 200);
  assert.equal(result.calls[0].body.run.app_name, "TextEdit");
  assert.deepEqual(result.calls[0].body.run.stages, body.timings);
  const { polish_ms } = result.calls[2].body.run.stages;
  assert.ok(Number.isInteger(polish_ms) && polish_ms >= 0);
  assert.deepEqual(result.calls[2].body.run.stages, {
    ...body.timings,
    polish_ms,
    server_timings: result.calls[2].body.run.stages.server_timings,
  });
  assert.equal(result.calls[1].body.input, "<text>\n  helo world\r\n\n</text>");

  const blank = await invoke(polish, {
    body: { ...body, text: " \t\r\n\u0085\u2003" },
  });
  expectError(blank, 400, "bad_request");
  assert.equal(blank.calls.length, 0);
});

Deno.test("validate before writing and count Unicode characters at both limits", async () => {
  const text = "📝".repeat(20000);
  const before_cursor = "📝".repeat(600);
  assert.equal(
    (await invoke(polish, {
      body: { ...run, text, context: { before_cursor } },
    })).status,
    200,
  );
  for (
    const body of [
      "{",
      null,
      {},
      ...[
        { run_id: "invalid" },
        { mode: "edit" },
        { text: 5 },
        { text: " " },
        { text: "\u0085\u2003" },
        { text: text + "x" },
        { context: [] },
        { context: { math_mode: "true" } },
        { context: { window_title: 4 } },
        { context: { before_cursor: before_cursor + "x" } },
        { context: { app_name: "a".repeat(201) } },
        { context: { window_title: "w".repeat(301) } },
        { timings: [] },
        { timings: { note: "t".repeat(2000) } },
      ].map((fields) => ({ ...run, ...fields })),
    ]
  ) {
    const result = await invoke(polish, { body });
    expectError(result, 400, "bad_request");
    assert.equal(result.calls.length, 0);
  }
  expectError(await invoke(token, { body: {} }), 400, "bad_request");
});

Deno.test("another user's run is never overwritten", async () => {
  const result = await invoke(polish, {
    body: { ...run, user_id: "other" },
    begin: () => Response.json(false),
  });
  expectError(result, 400, "bad_request");
  // The first write was refused, and there is no second one.
  assert.equal(result.calls.length, 2);
  assert.equal(result.calls[0].body.owner_id, user.sub);
});

Deno.test("a failed database write never costs the user their text", async () => {
  const fail = () => new Response("private input", { status: 500 });
  // The final record repeats the request, so a lost first write is still recorded.
  const recovered = await invoke(polish, { begin: fail });
  assert.equal(recovered.status, 200);
  assert.deepEqual(oldFields(recovered.data), { text: "Clean.", model });
  const [start, , finish] = recovered.calls;
  assert.deepEqual(finish.body.request_body, start.body.request_body);
  assert.equal(finish.body.run.source_text, run.text);
  const kept = await invoke(polish, { finish: fail });
  assert.equal(kept.status, 200);
  assert.equal(kept.calls.length, 4);
  assert.deepEqual(kept.calls[2], kept.calls[3]);
  assert.deepEqual(oldFields(kept.data), { text: "Clean.", model });
  // And a failed final record never replaces the real error.
  const both = await invoke(polish, {
    finish: fail,
    ai: () => new Response(null, { status: 401 }),
  });
  expectError(both, 502, "upstream");
});

Deno.test("the text never waits for either database write, and they stay in order", async () => {
  const order: string[] = [];
  let answered = () => {};
  const response = new Promise<void>((resolve) => answered = resolve);
  const original = globalThis.fetch;
  globalThis.fetch = async (input) => {
    if (!String(input).endsWith("/rpc/save_openai_call")) {
      order.push("model");
      return Response.json(success);
    }
    // No write finishes until the text has been returned.
    await response;
    order.push(order.includes("first write") ? "last write" : "first write");
    return Response.json(true);
  };
  try {
    const deferred: Promise<unknown>[] = [];
    const request = new Request("https://function.invalid", {
      method: "POST",
      headers: { authorization: signedIn },
      body: JSON.stringify(run),
    });
    const { status } = await endpoint(
      polish,
      (name) => env[name],
      (work) => deferred.push(work),
    )(request);
    assert.equal(status, 200);
    order.push("text");
    answered();
    await Promise.all(deferred);
  } finally {
    globalThis.fetch = original;
  }
  assert.deepEqual(order, ["model", "text", "first write", "last write"]);
});

Deno.test("a response that arrived is never sent to OpenAI twice", async () => {
  let attempts = 0;
  const result = await invoke(polish, {
    ai: () => {
      attempts++;
      return new Response("raw response");
    },
  });
  expectError(result, 502, "upstream");
  assert.equal(attempts, 1);
});

for (const action of [token, polish]) {
  Deno.test(`${action.name} requires an authenticated user and POST`, async () => {
    const missing = await invoke(action, { auth: "" });
    expectError(missing, 401, "unauthorized");
    assert.equal(missing.calls.length, 0);
    for (
      const auth of [
        "Bearer not-a-token",
        await login({ expires: "-1s" }),
        await login({ issuer: "https://other.invalid/auth/v1" }),
        await login({ audience: "other" }),
        await login({ claims: { role: "anon" } }),
        await login({ claims: { is_anonymous: true } }),
        await login({ claims: { sub: undefined } }),
        // A forged signature under the name of a real key.
        await login({ key: rotated }),
      ]
    ) {
      const result = await invoke(action, { auth });
      expectError(result, 401, "unauthorized");
      assert.equal(result.calls.length, 0);
    }
    // Only an unknown key name is worth asking Supabase about.
    const unknown = await invoke(action, {
      auth: await login({ key: rotated, kid: "forged" }),
    });
    expectError(unknown, 401, "unauthorized");
    assert.deepEqual(unknown.calls.map(({ url }) => url), [
      "https://project.invalid/auth/v1/.well-known/jwks.json",
    ]);
    expectError(await invoke(action, { method: "GET" }), 400, "bad_request");
    // A warm-up needs no login and does no work.
    const warm = await endpoint(action, () => undefined)(
      new Request("https://function.invalid", { method: "OPTIONS" }),
    );
    assert.equal(warm.status, 204);
  });

  Deno.test(`${action.name} sanitizes upstream errors and maps timeouts and rate limits`, async () => {
    const failures: [Reply, number, string][] = [
      [
        () =>
          new Response("raw response private input fake-openai", {
            status: 429,
          }),
        429,
        "rate_limited",
      ],
      [
        () => {
          throw new DOMException("private input", "TimeoutError");
        },
        504,
        "timeout",
      ],
      [() => new Response("raw response", { status: 401 }), 502, "upstream"],
      [() => new Response("raw response"), 502, "upstream"],
      [
        () =>
          Response.json({ status: "incomplete", output_text: "private input" }),
        502,
        "upstream",
      ],
    ];
    for (const [ai, status, code] of failures) {
      const result = await invoke(action, { ai });
      expectError(result, status, code);
      if (action === polish) {
        const saved = result.calls.at(-1)!;
        assert.equal(saved.body.run.error_code, code);
        assert.equal(saved.body.run.result, null);
        assert.doesNotMatch(
          JSON.stringify(saved.body),
          /raw response|fake-/,
        );
      }
    }
  });
}

Deno.test("a signing key rotated in later is accepted, and a key outage is not a bad login", async () => {
  const auth = await login({ key: rotated, kid: "next" });
  const keys = await publicKeys("next", rotated);
  const accepted = await invoke(polish, {
    auth,
    published: () => Response.json(keys),
  });
  assert.equal(accepted.status, 200);
  const outage = await invoke(polish, {
    auth,
    published: () => new Response(null, { status: 503 }),
  });
  expectError(outage, 500, "internal");
});

Deno.test("retry a transient model failure once between the two writes", async () => {
  let attempts = 0;
  const result = await invoke(polish, {
    ai: () =>
      ++attempts === 1
        ? new Response(null, { status: 503 })
        : Response.json(success),
  });
  assert.equal(result.status, 200);
  assert.equal(result.calls.length, 4);
  assert.equal(attempts, 2);
  const records = result.calls.at(-1)!.body.attempts;
  assert.equal(records[0].status, 503);
  assert.equal(records[1].status, 200);
  assert.deepEqual(records[1].response, success);
});

Deno.test("trace preserves provider IDs and usage but never sends them to the desktop", async () => {
  const body = {
    ...success,
    id: "resp_id",
    usage: { input_tokens: 12, output_tokens: 8 },
  };
  const result = await invoke(polish, {
    ai: () =>
      Response.json(body, {
        headers: { "x-request-id": "req_id", "openai-processing-ms": "40" },
      }),
  });
  const [attempt] = result.calls.at(-1)!.body.attempts;
  assert.equal(attempt.request_id, "req_id");
  assert.equal(attempt.processing_ms, "40");
  assert.deepEqual(attempt.response, body);
  assert.deepEqual(oldFields(result.data), { text: "Clean.", model });
});

Deno.test("auth errors can echo API keys, never store them", async () => {
  for (const action of [token, polish]) {
    const result = await invoke(action, {
      ai: () =>
        Response.json({
          error: {
            type: "invalid_request_error",
            code: "invalid_api_key",
            message: "Incorrect API key fake-openai",
          },
        }, { status: 401 }),
    });
    const saved = result.calls.at(-1)!.body;
    assert.equal(saved.attempts[0].error.code, "invalid_api_key");
    assert.doesNotMatch(JSON.stringify(saved), /fake-/);
  }
});

Deno.test("successful polish reports numeric server timings without extra requests", async () => {
  let attempts = 0;
  const result = await invoke(polish, {
    ai: () =>
      ++attempts === 1
        ? new Response(null, { status: 503 })
        : Response.json({ ...success, id: "resp_id" }),
  });
  assert.deepEqual(
    result.calls.map((call) => new URL(call.url).pathname),
    [
      "/rest/v1/rpc/save_openai_call",
      "/v1/responses",
      "/v1/responses",
      "/rest/v1/rpc/save_openai_call",
    ],
  );
  const timings = result.data.server_timings;
  assert.deepEqual(Object.keys(timings).sort(), [
    "auth_ms",
    "initial_db_ms",
    "parse_ms",
    "provider_attempt_1_ms",
    "provider_attempt_2_ms",
    "provider_ms",
    "total_ms",
  ]);
  for (const value of Object.values(timings)) {
    assert.ok(Number.isInteger(value) && (value as number) >= 0);
  }
  const saved = result.calls.at(-1)!.body;
  const { total_ms: _total, ...beforeWrite } = timings;
  assert.deepEqual(saved.run.stages.server_timings, beforeWrite);
  assert.equal(saved.run.stages.polish_ms, timings.provider_ms);
  assert.equal(saved.attempts[0].elapsed_ms, timings.provider_attempt_1_ms);
  assert.equal(saved.attempts[1].elapsed_ms, timings.provider_attempt_2_ms);
  assert.equal(saved.attempts[1].response_id, "resp_id");
});

Deno.test("math instructions leave the calculation to the desktop", () => {
  for (const mode of ["dictate", "spellcheck"] as const) {
    const plain = prompt(mode, "2+2=", {});
    assert.deepEqual(prompt(mode, "2+2=", { math_mode: false }), plain);
    const math = prompt(mode, "2+2=", { math_mode: true });
    assert.equal(math.input, plain.input);
    assert.match(
      math.instructions,
      mode === "dictate"
        ? /Never calculate or supply an answer/
        : /Never solve/,
    );
  }
});
