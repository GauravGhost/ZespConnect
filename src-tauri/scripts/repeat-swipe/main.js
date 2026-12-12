// `done` is the resume point.
const { from, to, durationMs, pauseMs, count } = params;

let done = store.get("done", 0);
while (count === 0 || done < count) {
  swipe(from, to, durationMs);
  done += 1;
  store.set("done", done);
  sleep(rand(pauseMs * 0.9, pauseMs * 1.1));
}
store.set("done", 0);
log(`Swiped ${done} times`);
