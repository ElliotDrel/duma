const errors = {
  unauthorized: [401, "Sign in to continue."],
  bad_request: [400, "The request is invalid."],
  rate_limited: [429, "OpenAI is busy. Please try again shortly."],
  timeout: [504, "OpenAI did not respond in time."],
  upstream: [502, "OpenAI could not complete the request."],
  internal: [500, "Duma could not complete the request."],
} as const;

export class Failure extends Error {
  constructor(readonly code: keyof typeof errors) {
    super(errors[code][1]);
  }
}

export function failure(error: unknown) {
  return error instanceof Failure ? error : new Failure("internal");
}

export type Context = {
  userId: string;
  supabase: string;
  serviceKey: string;
  openaiKey: string;
};

type Action = (request: Request, context: Context) => Promise<object>;

export function endpoint(
  action: Action,
  env = (name: string) => Deno.env.get(name),
) {
  return async (request: Request) => {
    try {
      const authorization = request.headers.get("authorization");
      if (!authorization || !/^Bearer \S+$/i.test(authorization)) {
        throw new Failure("unauthorized");
      }
      const supabase = env("SUPABASE_URL");
      const publishableKey =
        JSON.parse(env("SUPABASE_PUBLISHABLE_KEYS") ?? "{}").default;
      if (!supabase || !publishableKey) throw new Failure("internal");

      // Auth verifies the JWT and resolves the user. Never trust a caller-supplied id.
      const auth = await fetch(`${supabase}/auth/v1/user`, {
        headers: { apikey: publishableKey, authorization },
      });
      if (!auth.ok) {
        await auth.body?.cancel().catch(() => {});
        throw new Failure(
          [400, 401, 403].includes(auth.status) ? "unauthorized" : "internal",
        );
      }
      const user = await auth.json();
      if (!user?.id || user.role !== "authenticated" || user.is_anonymous) {
        throw new Failure("unauthorized");
      }
      if (request.method !== "POST") throw new Failure("bad_request");
      const serviceKey =
        JSON.parse(env("SUPABASE_SECRET_KEYS") ?? "{}").default;
      const openaiKey = env("OPENAI_API_KEY");
      if (!openaiKey || !serviceKey) throw new Failure("internal");
      const result = await action(request, {
        userId: user.id,
        supabase,
        serviceKey,
        openaiKey,
      });
      return Response.json(result, {
        headers: { "Cache-Control": "no-store" },
      });
    } catch (error) {
      const { code, message } = failure(error);
      // The only server-side trace of a bug, a bad setup or an outage. The stack
      // says which step failed; it never holds the user's text or a key.
      if (code === "internal") console.error("internal error", error);
      return Response.json({ error: { code, message } }, {
        status: errors[code][0],
      });
    }
  };
}

export async function openai(
  key: string,
  path: "responses" | "realtime/client_secrets",
  body: object,
  timeoutMs: number,
) {
  // Only Responses retries, once, on the same transient failures as the desktop.
  for (let attempt = 0;; attempt++) {
    if (attempt > 0) await new Promise((resolve) => setTimeout(resolve, 250));
    const retry = path === "responses" && attempt === 0;
    const signal = AbortSignal.timeout(timeoutMs);
    const timedOut = (error: unknown) =>
      signal.aborted ||
      (error instanceof DOMException && error.name === "TimeoutError");
    let response;
    try {
      response = await fetch(`https://api.openai.com/v1/${path}`, {
        method: "POST",
        headers: {
          Authorization: `Bearer ${key}`,
          "Content-Type": "application/json",
        },
        body: JSON.stringify(body),
        signal,
      });
    } catch (error) {
      if (retry && (timedOut(error) || error instanceof TypeError)) continue;
      throw new Failure(timedOut(error) ? "timeout" : "upstream");
    }
    if (!response.ok) {
      await response.body?.cancel().catch(() => {});
      // The status is the only clue to a wrong model name or a bad key.
      console.error(`openai ${path} answered ${response.status}`);
      if (
        retry &&
        ([408, 409, 429].includes(response.status) || response.status >= 500)
      ) {
        continue;
      }
      throw new Failure(response.status === 429 ? "rate_limited" : "upstream");
    }
    // OpenAI has already run this request, so a broken body is never re-sent.
    try {
      return await response.json();
    } catch (error) {
      throw new Failure(timedOut(error) ? "timeout" : "upstream");
    }
  }
}
