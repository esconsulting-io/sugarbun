import { readConfig, forceNodePath } from "multi-lib";
export default async function () {
  return { config: await readConfig(), forced: await forceNodePath() };
}
