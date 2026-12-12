import { type Context, Failure, openai } from "../_shared/api.ts";

export async function token(request: Request, { openaiKey }: Context) {
  if (await request.text()) throw new Failure("bad_request");

  const result = await openai(openaiKey, "realtime/client_secrets", {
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
  }, 5000);
  if (
    typeof result?.value !== "string" || !result.value.trim() ||
    !Number.isSafeInteger(result.expires_at) ||
    result.expires_at <= Date.now() / 1000
  ) {
    throw new Failure("upstream");
  }
  return { value: result.value, expires_at: result.expires_at };
}
