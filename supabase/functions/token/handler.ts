import { finish, trace } from "../_shared/trace.ts";
import { type Context, Failure, openai } from "../_shared/api.ts";

export async function token(request: Request, ctx: Context) {
  if (await request.text()) throw new Failure("bad_request");

  const call = trace("realtime/client_secrets", {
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
  let result;
  try {
    result = await openai(ctx.openaiKey, call, 5000);
  } finally {
    ctx.defer(finish(ctx, call));
  }
  if (
    typeof result?.value !== "string" || !result.value.trim() ||
    !Number.isSafeInteger(result.expires_at) ||
    result.expires_at <= Date.now() / 1000
  ) {
    throw new Failure("upstream");
  }
  return { value: result.value, expires_at: result.expires_at };
}
