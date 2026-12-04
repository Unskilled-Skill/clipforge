/** Inclusive/exclusive row window over cumulative measured heights. */
export function tableWindow(
  offsets: number[],
  top: number,
  height: number,
  overscan = 12,
) {
  const find = (value: number, strict: boolean) => {
    let low = 0,
      high = offsets.length;
    while (low < high) {
      const mid = (low + high) >>> 1;
      if (strict ? offsets[mid] <= value : offsets[mid] < value) low = mid + 1;
      else high = mid;
    }
    return low;
  };
  const count = Math.max(0, offsets.length - 1);
  return {
    first: Math.max(0, Math.min(count, find(top, true) - 1) - overscan),
    last: Math.min(count, find(top + height, false) + overscan),
  };
}
