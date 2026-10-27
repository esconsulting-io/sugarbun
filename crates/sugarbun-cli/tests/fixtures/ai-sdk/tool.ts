// The AI SDK (`ai` v6 + @ai-sdk/openai) against the test server's mock
// chat completions endpoint: a tool call, a structured object, and a stream.
import { createOpenAI } from "@ai-sdk/openai";
import { generateObject, generateText, stepCountIs, streamText, tool } from "ai";
import { z } from "zod";

export default async function ({ baseURL }: { baseURL: string }) {
  const provider = createOpenAI({ baseURL, apiKey: "test-key" });
  const model = provider.chat("mock-model");

  const calls: Array<{ a: number; b: number }> = [];
  const text = await generateText({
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
    prompt: "add 1234 and 5678",
  });

  const object = await generateObject({
    model,
    schema: z.object({ city: z.string(), country: z.string(), population: z.number().int() }),
    prompt: "largest city in Japan",
  });

  const stream = streamText({ model, prompt: "count" });
  const deltas: string[] = [];
  for await (const d of stream.textStream) deltas.push(d);

  return {
    text: text.text,
    steps: text.steps.length,
    calls,
    object: object.object,
    streamed: deltas.join(""),
    deltas: deltas.length,
    usage: await stream.usage,
  };
}
