import assert from 'node:assert/strict';
import test from 'node:test';
import { summarize } from '../../scripts/timing.mjs';

function run(action, delay, observation = 'exact_replacement') {
  const release = action === 'dictate' ? 800 : 0;
  const sent = release + delay;
  const exact = observation === 'exact_replacement';
  return {
    event: 'run_completed',
    run: { action, outcome: { status: 'completed', delivery: {
      paste_sent_ms: 30, paste_observed_ms: exact ? 50 : null,
      paste_outcome: exact ? 'Confirmed' : 'Unverified', observation, restore_ms: 4,
    } } },
    timings: {
      key_released: release, press_to_paste_ms: sent,
      press_to_observed_ms: exact ? sent + 20 : null, paste_finished: sent + 84,
      http_started: release, polish_done: sent - 30,
    },
    evidence: { server_timings: { total_ms: 50, provider_ms: 30, provider_attempt_1_ms: 30 },
      field_context: 'PRIVATE', transcript: { text: 'PRIVATE' } },
  };
}

test('matched actions keep release, dispatch, first exact match and restore separate', async () => {
  for (const shift of [0, 40]) {
    const rows = ['dictate', 'spell_check'].flatMap(action =>
      Array.from({ length: 20 }, (_, i) => run(action, 100 + shift + i * 10,
        i === 0 ? 'other_change' : i === 1 ? 'timeout' : 'exact_replacement')));
    const report = await summarize(rows);
    assert.equal(JSON.stringify(report).includes('PRIVATE'), false);
    for (const action of ['dictate', 'spell_check']) {
      const { coverage, stages_ms: s } = report[action];
      assert.equal(coverage, .9);
      assert.deepEqual(s.dispatch, { n: 20, median: 195 + shift, p95: 280 + shift });
      assert.deepEqual(s.verified, { n: 18, median: 225 + shift, p95: 310 + shift });
      assert.equal(s.paste_restore.median, 4);
      assert.equal(s.outside_handler.median, 115 + shift);
      assert.equal(s.provider_attempt_1.median, 30);
    }
  }
});

test('partial failure, cancellation and timeout stay separate from successful requests', async () => {
  const timed = run('dictate', 1300, 'other_change');
  delete timed.timings.polish_done;
  timed.timings.polish_timeout = 2000;
  timed.run.outcome.delivery.paste_observed_ms = 50; // unverified despite a timestamp
  const failed = { event: 'run_completed', run: { action: 'dictate', outcome: { status: 'failed' } },
    evidence: { failed_paste_timings: { backup_ms: 7 } } };
  const cancelled = { event: 'run_completed', run: { action: 'paste_last', outcome: { status: 'cancelled' } } };
  const { dictate: g, paste_last: last } = await summarize([timed, failed, cancelled]);
  assert.equal(g.dispatched, 1);
  assert.equal(g.failed, 1);
  assert.equal(g.coverage, 0);
  assert.equal(g.timeouts, 1);
  assert.equal(g.stages_ms.http_timeout.median, 1200);
  assert.equal(g.stages_ms.http, undefined);
  assert.equal(g.stages_ms.failed_paste_backup.median, 7);
  assert.equal(last.cancelled, 1);
  assert.equal(last.coverage, null);
});

test('Copy waits separate observed changes, expired polls and incomplete legacy records', async () => {
  const rows = [
    [{ copy_observed_wait_ms: 12, read_ms: 0 }],
    // Error text can describe a later failure or contradict the structured measurement.
    [{ copy_observed_wait_ms: 408, read_ms: 2, restore_ms: 6 }, 'Copy timed out'],
    [{ copy_timeout_ms: 403, send_shortcut_ms: 5 }, 'Clipboard changed'],
    [{ copy_wait_ms: 19, read_ms: 0 }, 'PRIVATE read failure'],
    [{ copy_wait_ms: 405 }, 'Copy timed out'],
    [{ copy_timeout_ms: null, copy_wait_ms: -1, PRIVATE_ms: 3 }, 'Unexpected error'],
    [{ copy_observed_wait_ms: 'PRIVATE' }, 'Clipboard changed'],
  ].map(([copy_timings, error]) => ({
    event: 'run_completed',
    run: { action: 'spell_check', outcome: error ? { status: 'failed', error } : { status: 'completed' } },
    evidence: { copy_timings },
  }));
  const report = await summarize(rows);
  const s = report.spell_check.stages_ms;
  assert.deepEqual(s.copy_wait, { n: 3, median: 19, p95: 408 });
  assert.deepEqual(s.copy_timeout, { n: 1, median: 403, p95: 403 });
  assert.deepEqual(s.copy_wait_unknown, { n: 1, median: 405, p95: 405 });
  assert.equal(s.copy_restore.median, 6);
  assert.equal(s.copy_send_shortcut.median, 5);
  assert.equal(s.copy_copy_wait, undefined);
  assert.doesNotMatch(JSON.stringify(report), /PRIVATE|Copy timed out|Clipboard changed|Unexpected error/);
});

test('partial rows do not obscure separate focus and selection samples', async () => {
  const row = run('spell_check', 100);
  Object.assign(row.timings, { focus_started: 5, focus_ready: 25, selection_ready: 32 });
  const partial = { event: 'run_completed', run: { action: 'spell_check', outcome: { status: 'failed' } },
    evidence: null, timings: null };
  const { spell_check: g } = await summarize([partial, row]);
  assert.equal(g.failed, 1);
  assert.equal(g.stages_ms.focus.median, 20);
  assert.deepEqual(g.stages_ms.selection, { n: 1, median: 7, p95: 7 });
});

test('even an exact confirmation cannot precede dispatch', async () => {
  const row = run('dictate', 100);
  row.run.outcome.delivery.paste_observed_ms = 29;
  const { dictate: g } = await summarize([row]);
  assert.equal(g.coverage, 0);
  assert.equal(g.stages_ms.verified, undefined);
  assert.equal(g.stages_ms.dispatch_to_verified, undefined);
});

test('text and audio retries stay separate from live writing and explicit paste', async () => {
  const rows = ['spell_check', 'dictate', 'paste_last'].map(action => ({
    event: 'run_completed', run: { action, outcome: { status: 'failed' } },
    evidence: { source_run_id: 'original' },
  }));
  const report = await summarize(rows);
  assert.equal(report.history_retry.failed, 2);
  assert.equal(report.paste_last.failed, 1);
  assert.equal(report.spell_check, undefined);
  assert.equal(report.dictate, undefined);
});

test('microphone readiness splits by known backlog and excludes retries and failed opens', async () => {
  const rows = [0, 1, 3, null, 0, 0].map((pending, i) => {
    const row = run('dictate', 500);
    row.evidence.pending_at_start = pending;
    row.timings.mic_started = 10 + i;
    return row;
  });
  rows[4].evidence.source_run_id = 'retry';
  rows[5].run.outcome = { status: 'failed', stage: 'microphone', error: 'Device unavailable' };
  rows[5].evidence = { pending_at_start: 0 };
  rows[5].timings = { mic_opening: 5, mic_open_failed: 15 };
  Object.assign(rows[1].timings, { polish_queued: 850, polish_admitted: 900 });
  const report = await summarize(rows);
  const s = report.dictate.stages_ms;
  assert.equal(report.dictate.failed, 1);
  assert.deepEqual(s.mic_open, { n: 1, median: 10, p95: 10 });
  assert.deepEqual(s.press_to_mic_idle, { n: 1, median: 10, p95: 10 });
  assert.deepEqual(s.press_to_mic_overlap, { n: 2, median: 11.5, p95: 12 });
  assert.equal(report.history_retry.stages_ms.press_to_mic_idle, undefined);
  assert.deepEqual(s.polish_wait, { n: 1, median: 50, p95: 50 });
});
