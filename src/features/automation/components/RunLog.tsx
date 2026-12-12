import { useVirtualizer } from "@tanstack/react-virtual";
import { useEffect, useMemo, useRef, useState } from "react";

import { cn } from "@/lib/utils";
import type { RunLogLine } from "@/types";

const ROW_HEIGHT = 20;
const BOTTOM_TOLERANCE_PX = 24;

/** One display row: a log line, or one line of a multi-line log text. */
interface LogRowData {
  at: number;
  text: string;
  /** Continuation rows leave the time blank. */
  continues: boolean;
}

/** A run's log in monospace; it follows new lines while scrolled to the bottom. */
export function RunLog({ lines }: { lines: RunLogLine[] }) {
  const [scrollElement, setScrollElement] = useState<HTMLDivElement | null>(null);
  const followsEnd = useRef(true);
  const rows = useMemo(() => lines.flatMap(toRows), [lines]);
  const virtualizer = useVirtualizer({
    count: rows.length,
    getScrollElement: () => scrollElement,
    estimateSize: () => ROW_HEIGHT,
    overscan: 20,
  });

  useEffect(() => {
    if (followsEnd.current && rows.length > 0) virtualizer.scrollToIndex(rows.length - 1);
  }, [rows.length, virtualizer]);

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
      {rows.length === 0 ? (
        <p className="text-muted-foreground p-1">No output yet.</p>
      ) : (
        <div className="relative w-full" style={{ height: virtualizer.getTotalSize() }}>
          {virtualizer.getVirtualItems().map((item) => (
            <LogRow key={item.key} row={rows[item.index]} top={item.start} />
          ))}
        </div>
      )}
    </div>
  );
}

function toRows(line: RunLogLine): LogRowData[] {
  return line.text.split("\n").map((text, index) => ({ at: line.at, text, continues: index > 0 }));
}

function LogRow({ row, top }: { row: LogRowData; top: number }) {
  return (
    <div
      className="absolute left-0 w-full whitespace-pre"
      style={{ height: ROW_HEIGHT, transform: `translateY(${top}px)` }}
    >
      <span
        className={cn("text-muted-foreground tabular-nums", row.continues && "invisible")}
        aria-hidden={row.continues}
      >
        {new Date(row.at).toLocaleTimeString()}
      </span>{" "}
      {row.text}
    </div>
  );
}
