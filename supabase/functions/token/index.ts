import { endpoint } from "../_shared/api.ts";
import { token } from "./handler.ts";

Deno.serve(endpoint(token));
