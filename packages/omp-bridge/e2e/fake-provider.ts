// Test-only omp extension: a model named smfake/fake that answers from a script, so the bridge
// can be checked against real omp with no provider account or network.
import { createMockModel } from "@oh-my-pi/pi-ai/providers/mock";
const mock = createMockModel({
  responses: [
    { content: [{ type: "toolCall", name: "read", arguments: { path: "hello.txt" } }] },
    { content: ["Read it. The file says hi."] },
  ],
});
export default function (pi: any) {
  pi.registerProvider("smfake", {
    baseUrl: "http://127.0.0.1:9",
    apiKey: "unused",
    api: "smfake-api",
    streamSimple: mock.stream,
    models: [{ id: "fake", name: "Fake", reasoning: false, input: ["text"], cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 }, contextWindow: 100000, maxTokens: 4000 }],
  });
}
