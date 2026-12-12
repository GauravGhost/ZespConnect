import { useVirtualizer } from "@tanstack/react-virtual";
import { useEffect, useRef, useState } from "react";

import type { RunLogLine } from "@/types";

const ROW_HEIGHT = 20;
const BOTTOM_TOLERANCE_PX = 24;

/** A run's log in monospace; it follows new lines while scrolled to the bottom. */
export function RunLog({ lines }: { lines: RunLogLine[] }) {
  const [scrollElement, setScrollElement] = useState<HTMLDivElement | null>(null);
  const followsEnd = useRef(true);
  const virtualizer = useVirtualizer({
    count: lines.length,
    getScrollElement: () => scrollElement,
    estimateSize: () => ROW_HEIGHT,
    overscan: 20,
  });

  useEffect(() => {
    if (followsEnd.current && lines.length > 0) virtualizer.scrollToIndex(lines.length - 1);
  }, [lines.length, virtualizer]);

  function trackScroll() {
    if (!scrollElement) return;
    const distance =
      scrollElement.scrollHeight - scrollElement.scrollTop - scrollElement.clientHeight;
    followsEnd.current = distance <= BOTTOM_TOLERANCE_PX;
  }

  return (
    <div
      ref={setScrollElement}
      onScroll={trackScroll}
      className="bg-muted/60 h-64 overflow-auto rounded-[1.25rem] p-2 font-mono text-xs"
    >
      {lines.length === 0 ? (
        <p className="text-muted-foreground p-1">No output yet.</p>
      ) : (
        <div className="relative w-full" style={{ height: virtualizer.getTotalSize() }}>
          {virtualizer.getVirtualItems().map((item) => (
            <LogRow key={item.key} line={lines[item.index]} top={item.start} />
          ))}
        </div>
      )}
    </div>
  );
}

function LogRow({ line, top }: { line: RunLogLine; top: number }) {
  return (
    <div
      className="absolute left-0 w-full whitespace-pre"
      style={{ height: ROW_HEIGHT, transform: `translateY(${top}px)` }}
    >
      <span className="text-muted-foreground tabular-nums">
        {new Date(line.at).toLocaleTimeString()}
      </span>{" "}
      {line.text}
    </div>
  );
}
