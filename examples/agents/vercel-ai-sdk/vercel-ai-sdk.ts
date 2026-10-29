// A sugarbun tool that drives the Vercel AI SDK (`ai` v6) against OpenRouter.
// sugarbun does not install packages: run `npm ci` in this directory first, or
// use run.sh, which does it and runs the tool.
//
//   (cd examples/agents/vercel-ai-sdk && npm ci --ignore-scripts)
//   sugarbun run --allow-net=openrouter.ai --allow-env=OPENROUTER_API_TOKEN \
//     examples/agents/vercel-ai-sdk/vercel-ai-sdk.ts --args='{"mode":"text"}'
//
// Modes: "text" (generateText with a tool call, the default), "object"
// (generateObject with a zod schema), and "stream" (streamText).
import { createOpenAI } from "@ai-sdk/openai";
import { generateObject, generateText, stepCountIs, streamText, tool } from "ai";
import { z } from "zod";

type Args = {
  mode?: "text" | "object" | "stream";
  prompt?: string;
  model?: string;
};

const DEFAULT_MODEL = "openai/gpt-4o-mini";

export default async function (args: Args = {}) {
  const apiKey = sugarbun.env.get("OPENROUTER_API_TOKEN");
  if (!apiKey) throw new Error("OPENROUTER_API_TOKEN is not set (grant it with --allow-env)");

  const openrouter = createOpenAI({ baseURL: "https://openrouter.ai/api/v1", apiKey });
  // OpenRouter speaks the chat completions API, not OpenAI's responses API.
  const model = openrouter.chat(args.model ?? DEFAULT_MODEL);
  const mode = args.mode ?? "text";

  if (mode === "object") {
    const { object, usage } = await generateObject({
      model,
      schema: z.object({
        city: z.string(),
        country: z.string(),
        population: z.number().int().describe("approximate"),
      }),
      prompt: args.prompt ?? "Give me the largest city in Japan.",
    });
    return { mode, object, usage };
  }

  if (mode === "stream") {
    const result = streamText({
      model,
      prompt: args.prompt ?? "Count from one to five in words, comma separated.",
    });
    const chunks: string[] = [];
    for await (const delta of result.textStream) chunks.push(delta);
    return { mode, text: chunks.join(""), chunks: chunks.length, usage: await result.usage };
  }

  const calls: Array<{ a: number; b: number }> = [];
  const { text, steps, usage } = await generateText({
    model,
    tools: {
      add: tool({
        description: "Add two integers.",
        inputSchema: z.object({ a: z.number().int(), b: z.number().int() }),
        execute: async ({ a, b }) => {
          calls.push({ a, b });
          return { sum: a + b };
        },
      }),
    },
    stopWhen: stepCountIs(3),
    prompt: args.prompt ?? "Use the add tool to add 1234 and 5678, then reply with just the sum.",
  });
  return { mode, text, toolCalls: calls, steps: steps.length, usage };
}
