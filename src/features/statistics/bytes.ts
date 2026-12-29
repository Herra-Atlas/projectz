/** Human-readable byte and byte-rate formatting for the Tor statistics view. */

const UNITS = ["B", "KB", "MB", "GB", "TB"] as const;

/**
 * Formats a byte count with at most two decimals.
 *
 * Kept in one place so the cards, chart axis and tooltip all round the same way;
 * a second formatter is how a chart and the card above it start disagreeing by a
 * displayed unit.
 */
export const formatBytes = (bytes: number): string => {
  if (!Number.isFinite(bytes) || bytes <= 0) return "0 B";
  const index = Math.min(UNITS.length - 1, Math.floor(Math.log(bytes) / Math.log(1024)));
  const value = bytes / 1024 ** index;
  const digits = index === 0 ? 0 : value >= 100 ? 0 : value >= 10 ? 1 : 2;
  return `${value.toFixed(digits)} ${UNITS[index]}`;
};

export const formatSpeed = (bytesPerSecond: number): string => `${formatBytes(bytesPerSecond)}/s`;
