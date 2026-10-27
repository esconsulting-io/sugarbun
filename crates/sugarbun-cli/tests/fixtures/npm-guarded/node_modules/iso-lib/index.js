export function where() {
  if (typeof process !== "undefined") return "node";
  return "not node";
}
