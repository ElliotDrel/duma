import { finish, save, trace } from "../_shared/trace.ts";
import { type Context, Failure, failure, openai } from "../_shared/api.ts";
import { prompt, type PromptContext } from "./prompts.ts";

const model = "gpt-6-luna";
const uuid = /^[0-9a-f]{8}-(?:[0-9a-f]{4}-){3}[0-9a-f]{12}$/i;

function isObject(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

// before_cursor matches the desktop's MODEL_CONTEXT_CHARS.
const limits = { app_name: 200, window_title: 300, before_cursor: 600 };

function isContext(value: unknown): value is PromptContext {
  return isObject(value) &&
    (value.math_mode === undefined || typeof value.math_mode === "boolean") &&
    Object.entries(limits).every(([field, limit]) =>
      value[field] === undefined ||
      (typeof value[field] === "string" && [...value[field]].length <= limit)
    );
}

async function parse(request: Request) {
  const body: unknown = await request.json().catch(() => null);
  if (!isObject(body)) throw new Failure("bad_request");
  const { run_id, mode, text, context, timings = {} } = body;
  if (
    typeof run_id !== "string" || !uuid.test(run_id) ||
    (mode !== "dictate" && mode !== "spellcheck") ||
    typeof text !== "string" || !/\P{White_Space}/u.test(text) ||
    [...text].length > 20000 || !isContext(context) ||
    !isObject(timings) || JSON.stringify(timings).length > 2000
  ) {
    throw new Failure("bad_request");
  }
  return { run_id, mode, text, context, timings } as const;
}

function outputText(result: unknown) {
  if (!isObject(result) || result.status !== "completed") {
    throw new Failure("upstream");
  }
  let text = "";
  if (typeof result.output_text === "string") {
    text = result.output_text;
  } else if (Array.isArray(result.output)) {
    for (const item of result.output) {
      if (!Array.isArray(item?.content)) continue;
      for (const part of item.content) {
        if (part?.type === "output_text" && typeof part.text === "string") {
          text += part.text;
        }
      }
    }
  }
  if (!text.trim()) throw new Failure("upstream");
  return text;
}

const since = (started: number) => Math.round(performance.now() - started);

export async function polish(request: Request, ctx: Context) {
  const parseStarted = performance.now();
  const { run_id, mode, text, context, timings } = await parse(request);
  const run = {
    run_id,
    run_mode: mode,
    source_text: text,
    app_name: context.app_name ?? null,
    stages: timings,
  };
  const call = trace("responses", {
    model,
    ...prompt(mode, text, context),
    reasoning: { effort: "none" },
    store: true,
  });
  const parseMs = since(parseStarted);
  const started = performance.now();
  // Record the request while the model works. This serializes the call before any
  // attempt is added to it. The text never waits for the write to settle.
  const first: { ms?: number; error?: Failure } = {};
  const recorded = save(ctx, call, run)
    .catch((cause) => {
      first.error = failure(cause);
    })
    .finally(() => first.ms = since(started));
  let output = null;
  let error = null;
  try {
    const result = await openai(
      ctx.openaiKey,
      call,
      mode === "dictate" ? 6000 : 15000,
    );
    output = outputText(result);
  } catch (cause) {
    error = failure(cause);
  }
  const providerMs = since(started);
  // Another user owns this run, and the database refuses to change it. Any other failed
  // write must not cost the user text that is already here: the final record below
  // carries the same request.
  if (first.error?.code === "bad_request") throw first.error;
  const server_timings: Record<string, number> = {
    auth_ms: ctx.authMs,
    parse_ms: parseMs,
    provider_ms: providerMs,
  };
  if (first.ms !== undefined) server_timings.initial_db_ms = first.ms;
  call.attempts.forEach((attempt, index) => {
    server_timings[`provider_attempt_${index + 1}_ms`] = attempt
      .elapsed_ms as number;
  });
  // Sent only after the first write settles, so the result replaces the request. It
  // never delays the text, replaces the real error or fails the request.
  ctx.defer(recorded.then(() =>
    finish(ctx, call, {
      ...run,
      result: output,
      model_name: model,
      error_code: error?.code ?? null,
      stages: { ...timings, polish_ms: providerMs, server_timings },
    })
  ));
  if (error) throw error;
  const total_ms = since(ctx.started);
  return {
    text: output,
    model,
    server_timings: { ...server_timings, total_ms },
  };
}
