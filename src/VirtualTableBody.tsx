import { tableWindow } from "./table-window";
import {
  Children,
  Fragment,
  isValidElement,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type ReactNode,
  type ReactElement,
} from "react";
function flatten(children: ReactNode, prefix = ""): ReactElement[] {
  return Children.toArray(children).flatMap((child, i) => {
    if (!isValidElement(child)) return [];
    const key = prefix + "/" + String(child.key ?? i);
    return child.type === Fragment
      ? flatten((child.props as { children: ReactNode }).children, key)
      : [cloneElement(child, { key })];
  });
}
export function VirtualTableBody({
  children,
  focusPath,
  columns = 7,
}: {
  children: ReactNode;
  focusPath?: string;
  columns?: number;
}) {
  const body = useRef<HTMLTableSectionElement>(null);
  const rows = useMemo(() => flatten(children), [children]);
  const [viewport, setViewport] = useState({ top: 0, height: 800 });
  const heights = useRef(new Map<string, number>());
  const [revision, setRevision] = useState(0);
  const keys = rows.map((r, i) => String(r.key ?? i));
  const offsets = useMemo(() => {
    const result = [0];
    rows.forEach((r, i) =>
      result.push(
        result[i] +
          (heights.current.get(String(r.key ?? i)) ??
            (String((r.props as { className?: string }).className).includes(
              "st-group",
            )
              ? 38
              : 64)),
      ),
    );
    return result;
  }, [rows, revision]);
  useLayoutEffect(() => {
    const root = body.current?.closest(".st-scroll");
    if (!root) return;
    const update = () => {
      const b = body.current;
      if (b)
        setViewport({
          top: Math.max(
            0,
            root.scrollTop -
              (b.getBoundingClientRect().top -
                root.getBoundingClientRect().top +
                root.scrollTop),
          ),
          height: root.clientHeight,
        });
    };
    update();
    body.current
      ?.closest("table")
      ?.setAttribute("aria-rowcount", String(rows.length + 1));
    root.addEventListener("scroll", update, { passive: true });
    const resize = new ResizeObserver(update);
    resize.observe(root);
    return () => {
      root.removeEventListener("scroll", update);
      resize.disconnect();
    };
  }, []);
  useLayoutEffect(() => {
    body.current
      ?.closest("table")
      ?.setAttribute("aria-rowcount", String(rows.length + 1));
  }, [rows.length]);
  const { first, last } = tableWindow(offsets, viewport.top, viewport.height);
  const indices =
    rows.length < 150
      ? rows.map((_, i) => i)
      : Array.from({ length: Math.max(0, last - first) }, (_, i) => i + first);
  const focused = rows.findIndex(
    (r) =>
      (r.props as { "data-clip-path"?: string })["data-clip-path"] ===
      focusPath,
  );
  if (focused >= 0 && !indices.includes(focused)) indices.push(focused);
  indices.sort((a, b) => a - b);
  useLayoutEffect(() => {
    const root = body.current?.closest(".st-scroll");
    if (!root || focused < 0) return;
    const item = body.current?.querySelector<HTMLElement>(
      '[data-clip-path="' + CSS.escape(focusPath ?? "") + '"]',
    );
    if (item) {
      item.scrollIntoView({ block: "nearest" });
      if (body.current?.contains(document.activeElement))
        item.focus({ preventScroll: true });
    }
  }, [focusPath]);
  useEffect(() => {
    const b = body.current;
    if (!b) return;
    const observer = new ResizeObserver((entries) => {
      let changed = false;
      for (const e of entries) {
        const key = (e.target as HTMLElement).dataset.virtualKey;
        if (
          key &&
          Math.abs((heights.current.get(key) ?? 0) - e.contentRect.height) > 1
        ) {
          heights.current.set(key, e.contentRect.height);
          changed = true;
        }
      }
      if (changed) setRevision((n) => n + 1);
    });
    for (const row of Array.from(b.rows)) {
      if (row.dataset.virtualKey) observer.observe(row);
    }
    return () => observer.disconnect();
  }, [rows, first, last]);
  let previous = 0;
  const drawn: ReactNode[] = [];
  for (const index of indices) {
    if (index > previous)
      drawn.push(
        <tr key={"gap-" + index} aria-hidden="true">
          <td
            colSpan={columns}
            style={{
              height: offsets[index] - offsets[previous],
              padding: 0,
              border: 0,
            }}
          />
        </tr>,
      );
    const row = rows[index];
    drawn.push(
      <Fragment key={keys[index]}>
        {/* clone keeps the original row events and semantics */}
        {isValidElement(row) && (
          <MeasuredRow row={row} index={index} rowKey={keys[index]} />
        )}
      </Fragment>,
    );
    previous = index + 1;
  }
  if (previous < rows.length)
    drawn.push(
      <tr key="gap-end" aria-hidden="true">
        <td
          colSpan={columns}
          style={{
            height: offsets[rows.length] - offsets[previous],
            padding: 0,
            border: 0,
          }}
        />
      </tr>,
    );
  return <tbody ref={body}>{drawn}</tbody>;
}
import { cloneElement } from "react";
function MeasuredRow({
  row,
  index,
  rowKey,
}: {
  row: ReactElement;
  index: number;
  rowKey: string;
}) {
  return cloneElement(row as ReactElement<Record<string, unknown>>, {
    "aria-rowindex": index + 2,
    "data-virtual-key": rowKey,
  });
}

/** Defers expensive labels, images and row controls until the row enters the window. */
export function LazyTableRow({
  render,
  ...attributes
}: { render: () => ReactElement; "data-clip-path": string } & Record<
  string,
  unknown
>) {
  return cloneElement(
    render() as ReactElement<Record<string, unknown>>,
    attributes,
  );
}
