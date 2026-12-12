import { endpoint } from "../_shared/api.ts";
import { polish } from "./handler.ts";

Deno.serve(endpoint(polish));
