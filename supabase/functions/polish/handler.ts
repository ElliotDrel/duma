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
    (value.vocabulary === undefined ||
      (Array.isArray(value.vocabulary) && value.vocabulary.length <= 32 &&
        value.vocabulary.every((word: unknown) =>
          typeof word === "string" && word.trim() && [...word].length <= 128 &&
          !/[<>\p{Cc}\p{Zl}\p{Zp}]/u.test(word)
        ))) &&
    (value.math_mode === undefined || typeof value.math_mode === "boolean") &&
    Object.entries(limits).every(([field, limit]) =>
      value[field] === undefined ||
      (typeof value[field] === "string" && [...value[field]].length <= limit)
    );
}

// Mask only in the provider prompt. Both generations of desktop clients
// expect the original selection and real result in runs and in Paste last.
function protect(text: string, ranges: unknown) {
  if (ranges === undefined) return { input: text, restore: (s: string) => s };
  const prefix = "__DUMA_KEEP_";
  if (!Array.isArray(ranges) || text.includes(prefix)) {
    throw new Failure("bad_request");
  }
  const literals: string[] = [];
  let input = "";
  let cursor = 0;
  for (const range of ranges) {
    if (!Array.isArray(range) || range.length !== 2) {
      throw new Failure("bad_request");
    }
    const [start, end] = range;
    if (
      !Number.isInteger(start) || !Number.isInteger(end) || start < cursor ||
      end <= start || end > text.length ||
      /[\uDC00-\uDFFF]/.test(text[start]) ||
      /[\uDC00-\uDFFF]/.test(text[end])
    ) throw new Failure("bad_request");
    input += text.slice(cursor, start) + prefix + literals.length + "__";
    literals.push(text.slice(start, end));
    cursor = end;
  }
  input += text.slice(cursor);
  if ([...input].length > 20000) throw new Failure("bad_request");
  return {
    input,
    restore(output: string) {
      let index = 0;
      const restored = output.replace(/__DUMA_KEEP_(\d+)__/g, (_, id) => {
        if (index >= literals.length || id !== String(index)) {
          throw new Failure("upstream");
        }
        return literals[index++];
      });
      if (index !== literals.length || restored.includes(prefix)) {
        throw new Failure("upstream");
      }
      return restored;
    },
  };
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
  const protectedText = protect(text, body.literal_ranges);
  return { run_id, mode, text, context, timings, protectedText } as const;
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
  const { run_id, mode, text, context, timings, protectedText } = await parse(
    request,
  );
  const run = {
    run_id,
    run_mode: mode,
    source_text: text,
    app_name: context.app_name ?? null,
    stages: timings,
  };
  const call = trace("responses", {
    model,
    ...prompt(mode, protectedText.input, context, protectedText.input !== text),
    reasoning: { effort: "none" },
    store: true,
  });
  const parseMs = since(parseStarted);
  const saveStarted = performance.now();
  // Only a confirmed ownership claim permits sending text to the provider.
  await save(ctx, call, run);
  const initialDbMs = since(saveStarted);

  const started = performance.now();
  let output = null;
  let error = null;
  try {
    const result = await openai(
      ctx.openaiKey,
      call,
      mode === "dictate" ? 6000 : 15000,
    );
    output = protectedText.restore(outputText(result));
  } catch (cause) {
    error = failure(cause);
  }
  const providerMs = since(started);
  const server_timings: Record<string, number> = {
    auth_ms: ctx.authMs,
    parse_ms: parseMs,
    initial_db_ms: initialDbMs,
    provider_ms: providerMs,
  };
  call.attempts.forEach((attempt, index) => {
    server_timings[`provider_attempt_${index + 1}_ms`] = attempt
      .elapsed_ms as number;
  });
  ctx.defer(finish(ctx, call, {
    ...run,
    result: output,
    model_name: model,
    error_code: error?.code ?? null,
    stages: { ...timings, polish_ms: providerMs, server_timings },
  }));
  if (error) throw error;
  return {
    text: output,
    model,
    server_timings: { ...server_timings, total_ms: since(ctx.started) },
  };
}
