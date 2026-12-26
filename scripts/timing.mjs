// Offline only. Never forward a log object, free-form key or error to stdout.
import { createReadStream } from 'node:fs';
import { createInterface } from 'node:readline';

const valid = n => Number.isFinite(n) && n >= 0;
const span = (start, end) => valid(start) && valid(end) && end >= start ? end - start : null;

function stats(values) {
  values.sort((a, b) => a - b);
  const n = values.length;
  const median = (values[Math.floor((n - 1) / 2)] + values[Math.floor(n / 2)]) / 2;
  return { n, median, p95: values[Math.ceil(n * .95) - 1] };
}

export async function summarize(rows) {
  const groups = new Map();
  for await (const row of rows) {
    if (row?.event !== 'run_completed') continue;
    const { action, outcome } = row.run ?? {};
    if (!['dictate', 'spell_check', 'solve_math', 'paste_last', 'paste_raw'].includes(action)) continue;
    const t = row.timings ?? {};
    const e = row.evidence ?? {};
    const retry = (action === 'dictate' || action === 'spell_check') && e.source_run_id;
    const key = retry ? 'history_retry' : action;
    if (!groups.has(key)) groups.set(key, {
      runs: 0, failed: 0, cancelled: 0, unchanged: 0, timeouts: 0, fallbacks: 0,
      dispatched: 0, confirmed: 0, stages_ms: {},
    });
    const g = groups.get(key);
    g.runs++;
    if (outcome?.status === 'failed') g.failed++;
    if (outcome?.status === 'cancelled') g.cancelled++;
    if (outcome === 'unchanged') g.unchanged++;
    if (valid(t.polish_timeout)) g.timeouts++;
    if (action === 'dictate' && !retry && (e.guard_rejected || e.polish_error || valid(t.polish_timeout))) g.fallbacks++;
    function add(name, ms) {
      if (valid(ms)) (g.stages_ms[name] ??= []).push(ms);
    }
    function fields(prefix, obj, names) {
      for (const name of names.split(' ')) add(prefix + name, obj?.[name + '_ms']);
    }
    const origin = action === 'dictate' && !retry ? t.key_released : 0;
    add('to_run_log', span(origin, row.total_ms));
    add('job_started', t.job_started);
    add('focus', span(t.focus_started, t.focus_ready));
    add('selection', span(t.focus_ready, t.selection_ready));
    add('mic_open', span(t.mic_opening, t.mic_started ?? t.mic_open_failed));
    if (action === 'dictate' && !retry && valid(e.pending_at_start))
      add(e.pending_at_start === 0 ? 'press_to_mic_idle' : 'press_to_mic_overlap', t.mic_started);
    add('polish_wait', span(t.polish_queued, t.polish_admitted));
    add('mic_stop', span(t.mic_stopping, t.mic_stopped ?? t.mic_stop_failed));
    fields('recording_', e.recording, 'open first_audio');
    fields('speech_', e.transcript, 'connect session_ready first_delta commit_sent committed final commit_to_final');
    add('speech_access', span(t.live_started, t.socket_started));
    add('to_transcript', span(origin, t.transcript_done));
    add('access', span(t.access_started, t.http_started));
    const http = span(t.http_started, t.polish_done);
    add(e.polish_error ? 'http_failed' : 'http', http);
    add('http_timeout', span(t.http_started, t.polish_timeout));
    fields('server_', e.server_timings, 'auth parse initial_db provider final_db total');
    for (const [name, ms] of Object.entries(e.server_timings ?? {})) {
      if (/^provider_attempt_[1-9]\d?_ms$/.test(name)) add(name.slice(0, -3), ms);
    }
    add('outside_handler', span(e.server_timings?.total_ms, http));
    for (const name of ['audio_save', 'order_wait', 'newest', 'recovery', 'clipboard_recovery']) {
      add(name, span(t[name + '_started'], t[name + '_done']));
    }
    add('delivery_schedule', span(t.delivery_queued, t.delivery_lock_started));
    add('delivery_lock', span(t.delivery_lock_started, t.delivery_started));
    add('target', span(t.delivery_started, t.target_ready));
    const clipboard = 'clipboard_wait modifier_wait backup clipboard_write settle send_shortcut read restore';
    const copy = e.copy_timings;
    fields('copy_', copy, clipboard);
    if (valid(copy?.copy_timeout_ms)) add('copy_timeout', copy.copy_timeout_ms);
    else if (valid(copy?.copy_observed_wait_ms)) add('copy_wait', copy.copy_observed_wait_ms);
    // Old logs used the same wait key for both paths. Only a clipboard
    // change reached the read step, even if reading or restoration failed.
    else add(valid(copy?.read_ms) ? 'copy_wait' : 'copy_wait_unknown', copy?.copy_wait_ms);
    fields('failed_paste_', e.failed_paste_timings, clipboard);
    const d = outcome?.delivery;
    if (outcome?.status !== 'completed' || !valid(d?.paste_sent_ms)) continue;
    g.dispatched++;
    fields('paste_', d, clipboard);
    add('dispatch', span(origin, t.press_to_paste_ms));
    add('through_clipboard', span(origin, t.paste_finished));
    const lag = span(d.paste_sent_ms, d.paste_observed_ms);
    if (d.paste_outcome === 'Confirmed' && d.observation === 'exact_replacement' && valid(lag)) {
      g.confirmed++;
      add('dispatch_to_verified', lag);
      add('verified', span(origin, t.press_to_observed_ms));
    }
  }
  for (const g of groups.values()) {
    g.coverage = g.dispatched ? g.confirmed / g.dispatched : null;
    for (const [name, values] of Object.entries(g.stages_ms)) g.stages_ms[name] = stats(values);
  }
  return Object.fromEntries(groups);
}

async function* read(files) {
  for (const path of files) {
    let number = 0;
    for await (const line of createInterface({ input: createReadStream(path) })) {
      number++;
      if (!line.trim()) continue;
      try { yield JSON.parse(line); }
      catch { throw new Error('Invalid JSON at line ' + number); }
    }
  }
}

if (import.meta.main) {
  if (!process.argv[2]) throw new Error('Usage: node scripts/timing.mjs LOG.jsonl [...]');
  console.log(JSON.stringify(await summarize(read(process.argv.slice(2))), null, 2));
}
