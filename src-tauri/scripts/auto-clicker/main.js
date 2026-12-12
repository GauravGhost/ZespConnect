// Taps in batches so stop and the action limit stay responsive. `done` is the resume point.
const MAX_BATCH = 50;
const { point, intervalMs, count } = params;

let done = store.get("done", 0);
while (count === 0 || done < count) {
  const batch = count === 0 ? MAX_BATCH : Math.min(MAX_BATCH, count - done);
  tapBurst(point, batch, intervalMs);
  done += batch;
  store.set("done", done);
}
store.set("done", 0);
log(`Tapped ${done} times`);
