import {
  createLocalJWKSet,
  createRemoteJWKSet,
  errors as jose,
  jwtVerify,
  type JWTVerifyGetKey,
} from "npm:jose@6.2.0";
import type { trace } from "./trace.ts";

declare const EdgeRuntime: { waitUntil(work: Promise<unknown>): void };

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
  // performance.now() when the request reached the handler.
  started: number;
  authMs: number;
  // Finishes work after the response is sent. The runtime keeps the function alive for it.
  defer: (work: Promise<unknown>) => void;
};

type Action = (request: Request, context: Context) => Promise<object>;

// The runtime injects the project's public signing keys, so verifying a login needs no
// request. The published set covers a key rotated in since this function started.
function signingKeys(
  supabase: string,
  injected = '{"keys":[]}',
): JWTVerifyGetKey {
  const local = createLocalJWKSet(JSON.parse(injected));
  const published = createRemoteJWKSet(
    new URL(`${supabase}/auth/v1/.well-known/jwks.json`),
  );
  return (header, token) =>
    local(header, token).catch(() => published(header, token));
}

async function verify(token: string, supabase: string, keys: JWTVerifyGetKey) {
  try {
    const { payload } = await jwtVerify(token, keys, {
      issuer: `${supabase}/auth/v1`,
      audience: "authenticated",
      requiredClaims: ["exp"],
    });
    return payload;
  } catch (error) {
    // Failing to load the keys says nothing about the token.
    const unavailable = ["ERR_JWKS_TIMEOUT", "ERR_JWKS_INVALID"];
    throw error instanceof jose.JOSEError &&
        error.code !== "ERR_JOSE_GENERIC" &&
        !unavailable.includes(error.code)
      ? new Failure("unauthorized")
      : error;
  }
}

export function endpoint(
  action: Action,
  env = (name: string) => Deno.env.get(name),
  defer = (work: Promise<unknown>) => EdgeRuntime.waitUntil(work),
) {
  let keys: JWTVerifyGetKey | undefined;
  return async (request: Request) => {
    // Duma sends this while the user is still speaking, to start the function and open
    // the connection before there is any text to polish.
    if (request.method === "OPTIONS") {
      return new Response(null, { status: 204 });
    }
    const started = performance.now();
    try {
      const token = /^Bearer (\S+)$/i.exec(
        request.headers.get("authorization") ?? "",
      )?.[1];
      if (!token) throw new Failure("unauthorized");
      const supabase = env("SUPABASE_URL");
      if (!supabase) throw new Failure("internal");

      // The signature proves the user. Never trust a caller-supplied id.
      const authStarted = performance.now();
      keys ??= signingKeys(supabase, env("SUPABASE_JWKS"));
      const user = await verify(token, supabase, keys);
      const authMs = Math.round(performance.now() - authStarted);
      if (!user.sub || user.role !== "authenticated" || user.is_anonymous) {
        throw new Failure("unauthorized");
      }
      if (request.method !== "POST") throw new Failure("bad_request");
      const serviceKey =
        JSON.parse(env("SUPABASE_SECRET_KEYS") ?? "{}").default;
      const openaiKey = env("OPENAI_API_KEY");
      if (!openaiKey || !serviceKey) throw new Failure("internal");
      const result = await action(request, {
        userId: user.sub,
        supabase,
        serviceKey,
        openaiKey,
        started,
        authMs,
        defer,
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
  call: ReturnType<typeof trace>,
  timeoutMs: number,
) {
  const { api_path: path, request_body: body } = call;
  for (let attempt = 0;; attempt++) {
    if (attempt > 0) await new Promise((resolve) => setTimeout(resolve, 250));
    const retry = path === "responses" && attempt === 0;
    const signal = AbortSignal.timeout(timeoutMs);
    const started = performance.now();
    const entry: Record<string, unknown> = {
      started_at: new Date().toISOString(),
      timeout_ms: timeoutMs,
    };
    call.attempts.push(entry);
    let response: Response | undefined;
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
      const { headers, status } = response;
      entry.status = status;
      entry.request_id = headers.get("x-request-id");
      entry.processing_ms = headers.get("openai-processing-ms");
      if (!response.ok) {
        // Raw errors (especially authentication errors) can echo credentials.
        const error = await response.json().then((r) => r?.error).catch(() =>
          null
        );
        if (error) {
          entry.error = {
            type: error.type,
            code: error.code,
            param: error.param,
          };
        }
        if (retry && ([408, 409, 429].includes(status) || status >= 500)) {
          continue;
        }
        throw new Failure(status === 429 ? "rate_limited" : "upstream");
      }
      const result = await response.json();
      if (typeof result?.id === "string") entry.response_id = result.id;
      // Client secret responses contain a live bearer credential.
      entry.response = path === "responses" ? result : {
        expires_at: result?.expires_at,
        session: {
          id: result?.session?.id,
          type: result?.session?.type,
          audio: result?.session?.audio,
        },
      };
      return result;
    } catch (error) {
      if (error instanceof Failure) throw error;
      const timedOut = signal.aborted ||
        (error instanceof DOMException && error.name === "TimeoutError");
      entry.failure = timedOut
        ? "timeout"
        : response
        ? "invalid_body"
        : "network";
      // Never replay a successful request just because reading its body failed.
      if (!response && retry && (timedOut || error instanceof TypeError)) {
        continue;
      }
      throw new Failure(timedOut ? "timeout" : "upstream");
    } finally {
      entry.elapsed_ms = Math.round(performance.now() - started);
    }
  }
}
