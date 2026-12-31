// Optional local check. Supply an unmodified starter and the published 2026-07-28 schema.
"use strict";

const assert = require("node:assert/strict");
const { execFileSync } = require("node:child_process");
const { readFileSync } = require("node:fs");
const { resolve } = require("node:path");
const { Client } = require("@modelcontextprotocol/sdk/client/index.js");
const { StdioClientTransport } = require("@modelcontextprotocol/sdk/client/stdio.js");
const Ajv = require("ajv/dist/2020");

const tool = resolve(process.argv[2]);
const schema = JSON.parse(readFileSync(process.argv[3], "utf8"));
const ajv = new Ajv({ strict: false, validateFormats: false, allErrors: true });
ajv.addSchema(schema, "mcp");

const cases = [
    ["Discover", "server/discover", {}],
    ["ListTools", "tools/list", {}],
    ["ListResources", "resources/list", {}],
    ["ListResourceTemplates", "resources/templates/list", {}],
    ["ListPrompts", "prompts/list", {}],
    ["GetPrompt", "prompts/get", { name: "inspect", arguments: { name: "quota" } }],
    ["Complete", "completion/complete", {
        ref: { type: "ref/prompt", name: "inspect" },
        argument: { name: "name", value: "q" },
    }],
    ["ReadResource", "resources/read", { uri: "ui://superdeep/tools.html" }],
    ["CallTool", "tools/call", { name: "quota", arguments: { requested: 108 } }],
    ["InputRequired", "tools/call", { name: "quota", arguments: {} }],
];
const meta = {
    "io.modelcontextprotocol/protocolVersion": "2026-07-28",
    "io.modelcontextprotocol/clientCapabilities": { elicitation: { form: {} } },
};
for (const [name, method, args] of cases) {
    const params = { ...args, _meta: meta };
    const input = JSON.stringify({ jsonrpc: "2.0", id: 1, method, params }) + "\n";
    const wire = JSON.parse(execFileSync(tool, ["mcp"], { input, timeout: 10000 }));
    assert.equal(wire.id, 1);
    assert.equal(wire.jsonrpc, "2.0");
    assert.equal(wire.error, undefined);
    const ok = ajv.validate("mcp#/$defs/" + name + "Result", wire.result);
    assert(ok, name + " failed " + ajv.errorsText());
    console.log(name + "Result passed");
}

async function handshake() {
    const transport = new StdioClientTransport({ command: tool, args: ["mcp"] });
    const client = new Client({ name: "Superdeep-local-check", version: "1" });
    try {
        await client.connect(transport);
        const { tools } = await client.listTools();
        assert.deepEqual(tools.map(t => t.name), ["quota", "greet"]);
        const call = await client.callTool({ name: "quota", arguments: { requested: 105 } });
        assert.equal(call.structuredContent.value, 100);
        const prompts = await client.listPrompts();
        assert.equal(prompts.prompts[0].name, "inspect");
        const view = await client.readResource({ uri: "ui://superdeep/tools.html" });
        assert.equal(view.contents[0].mimeType, "text/html;profile=mcp-app");
        await client.ping();
        console.log("SDK passed initialize, list, call, prompts, UI read and ping");
    } finally {
        await client.close();
    }
}
handshake().catch(error => {
    console.error(error);
    process.exitCode = 1;
});
