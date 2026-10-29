// Helpers for weather.ts. Not exported from the toolkit entry, so not tools.

export function round(n: number, places: number): number {
  const f = 10 ** places;
  return Math.round(n * f) / f;
}

export function summarizeDay(day: string, high: number, low: number, rain: number, units: string): string {
  return `${day}: ${round(low, 1)} to ${round(high, 1)} ${units}, ${round(rain, 1)} mm`;
}
