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

async function save({ supabase, serviceKey }: Context, body: object) {
  const response = await fetch(`${supabase}/rest/v1/rpc/save_run`, {
    method: "POST",
    headers: {
      apikey: serviceKey,
      "Content-Type": "application/json",
    },
    body: JSON.stringify(body),
  });
  if (!response.ok) {
    await response.body?.cancel().catch(() => {});
    throw new Failure("internal");
  }
  const saved = await response.json();
  if (saved === false) throw new Failure("bad_request");
  if (saved !== true) throw new Failure("internal");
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

export async function polish(request: Request, ctx: Context) {
  const { run_id, mode, text, context, timings } = await parse(request);
  const run = {
    run_id,
    owner_id: ctx.userId,
    run_mode: mode,
    source_text: text,
    app_name: context.app_name ?? null,
    stages: timings,
  };
  await save(ctx, run);

  const started = performance.now();
  let output = null;
  let error = null;
  try {
    const result = await openai(ctx.openaiKey, "responses", {
      model,
      ...prompt(mode, text, context),
      reasoning: { effort: "none" },
      store: false,
    }, mode === "dictate" ? 6000 : 15000);
    output = outputText(result);
  } catch (cause) {
    error = failure(cause);
  }
  // Write a consistent input/result pair even if two attempts finish out of order.
  // The user already spoke, so a failed record must not cost them the text or
  // hide the real error.
  await save(ctx, {
    ...run,
    result: output,
    model_name: model,
    error_code: error?.code ?? null,
    stages: { ...timings, polish_ms: Math.round(performance.now() - started) },
  }).catch(() => console.error("saving the result failed"));
  if (error) throw error;
  return { text: output, model };
}
