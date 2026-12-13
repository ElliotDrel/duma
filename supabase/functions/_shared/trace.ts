import { type Context, Failure } from "./api.ts";

export function trace(
  path: "responses" | "realtime/client_secrets",
  body: object,
) {
  return {
    call_id: crypto.randomUUID(),
    api_path: path,
    request_body: body,
    attempts: [] as Record<string, unknown>[],
  };
}

export async function save(
  ctx: Context,
  call: ReturnType<typeof trace>,
  run?: object,
) {
  const response = await fetch(`${ctx.supabase}/rest/v1/rpc/save_openai_call`, {
    method: "POST",
    headers: { apikey: ctx.serviceKey, "Content-Type": "application/json" },
    body: JSON.stringify({ ...call, owner_id: ctx.userId, run }),
    signal: AbortSignal.timeout(3000),
  });
  if (!response.ok) {
    await response.body?.cancel().catch(() => {});
    throw new Failure("internal");
  }
  const saved = await response.json();
  if (saved === false) throw new Failure("bad_request");
  if (saved !== true) throw new Failure("internal");
}

// Keep the user's result on an outage. Retry only the DB write, with the same ID.
export async function finish(
  ctx: Context,
  call: ReturnType<typeof trace>,
  run?: object,
) {
  try {
    await save(ctx, call, run);
  } catch {
    await save(ctx, call, run).catch(() =>
      console.error("saving OpenAI result failed", call.call_id)
    );
  }
}
