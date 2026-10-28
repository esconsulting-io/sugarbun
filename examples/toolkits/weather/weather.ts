// A toolkit in AgentFlow's format: every exported function (a declaration,
// or a const arrow or function expression) is a tool, its JSDoc is the
// tool's metadata, and its TypeScript parameter types become the tool's
// args_schema. No npm packages; one relative import.
//
//   sugarbun inspect examples/toolkits/weather/weather.ts
//   sugarbun run examples/toolkits/weather/weather.ts --export convert_temperature --args '{"value": 21}'
//   sugarbun run examples/toolkits/weather/weather.ts --export get_forecast --allow-net=api.open-meteo.com \
//     --args '{"latitude": 59.91, "longitude": 10.75}'
//
// SugarBun reports tags such as @allowNet and @tags raw and grants nothing
// from them: a host (AgentFlow) reads get_forecast's @allowNet and passes
// that host as the call's network grant.

import { round, summarizeDay } from "./format.ts";

/**
 * Convert a temperature between Celsius and Fahrenheit.
 *
 * @param value The temperature to convert
 * @param to Target unit, "F" or "C"
 * @tags weather, units
 * @category Weather
 * @icon thermometer
 */
export const convert_temperature = (value: number, to: string = "F") => {
  if (to !== "F" && to !== "C") throw new TypeError(`unknown unit ${JSON.stringify(to)}`);
  const converted = to === "F" ? value * 9 / 5 + 32 : (value - 32) * 5 / 9;
  return { value: round(converted, 1), unit: to };
};

/**
 * @name get_forecast
 * @description Daily high, low, and precipitation for a location, from Open-Meteo.
 * @param latitude Latitude in degrees
 * @param longitude Longitude in degrees
 * @param days How many days, 1 to 7
 * @tags weather, forecast
 * @category Weather
 * @icon cloud
 * @timelineSource open_meteo
 * @allowNet api.open-meteo.com
 */
export async function get_forecast(latitude: number, longitude: number, days?: integer) {
  const n = Math.min(Math.max(days ?? 3, 1), 7);
  const url = new URL("https://api.open-meteo.com/v1/forecast");
  url.searchParams.set("latitude", String(latitude));
  url.searchParams.set("longitude", String(longitude));
  url.searchParams.set("daily", "temperature_2m_max,temperature_2m_min,precipitation_sum");
  url.searchParams.set("forecast_days", String(n));
  url.searchParams.set("timezone", "UTC");
  const res = await fetch(url);
  if (!res.ok) throw new Error(`Open-Meteo answered ${res.status}`);
  const body = await res.json();
  return summarize_forecast(body.daily);
}

/**
 * Summarize a daily forecast (the `daily` object Open-Meteo returns) as one
 * line per day.
 *
 * @param daily Arrays keyed by field: time, temperature_2m_max, temperature_2m_min, precipitation_sum
 * @param units Temperature unit label
 * @requireApproval false
 */
export function summarize_forecast(daily: Record<string, number[]>, units?: string) {
  const time = (daily.time ?? []) as unknown as string[];
  return time.map((day, i) =>
    summarizeDay(day, daily.temperature_2m_max[i], daily.temperature_2m_min[i], daily.precipitation_sum[i], units ?? "°C"),
  );
}

type integer = number;
