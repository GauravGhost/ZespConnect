// Taps in batches so stop and the action limit stay responsive, and so one burst stays well
// inside the input link's idle timeout. `done` is the resume point.
const MAX_BATCH = 50;
const BURST_MS = 5000;
const { point, intervalMs, count } = params;
const fullBatch = Math.max(1, Math.min(MAX_BATCH, Math.floor(BURST_MS / intervalMs)));

let done = store.get("done", 0);
while (count === 0 || done < count) {
  const batch = count === 0 ? fullBatch : Math.min(fullBatch, count - done);
  tapBurst(point, batch, intervalMs);
  done += batch;
  store.set("done", done);
}
store.set("done", 0);
log(`Tapped ${done} times`);
