export function mode() {
  const env = process.env.NODE_ENV;
  return env || "none";
}
