import assert from 'node:assert/strict';
import { join } from 'node:path';

export const prompt = 'Return the fixture acknowledgement.';
export const chunks = ['Fixture ', 'acknowledged.'];
export const called = 'dshr benchmark fixture called';
export const endpoint = 'https://dshr-benchmark.invalid';
export const fixtureKey = 'benchmark-fixture';
export const todoItems = [{ content: 'Check tool result', status: 'in_progress' }, { content: 'Save session', status: 'pending' }];
export const todoResponse = 'Updated todo list: 1 pending, 1 in progress, 0 completed.';
export const todoCallId = 'tool_fixture_todo';
export const searchFile = 'search-fixture.txt';
export const searchLine = 'needle 中文 fixture';
export const lastSearchLine = 'read-only fixture last line';
export const mutationFile = 'mutation-fixture.txt';
export const mutationInitial = 'Fixture\nbefore\n';
export const mutationFinal = 'Fixture\nfrom edit\n';
export const reasoningPieces = Array.from({ length: 32 }, (_, index) =>
  `Synthetic provider fragment ${index + 1}: 中文 fixture for streaming and replay. `);
export const reasoningSignature = 'synthetic-benchmark-signature';
const search = [
  { name: 'glob', id: 'tool_fixture_glob', args: { pattern: searchFile }, property: 'pattern', text: searchFile },
  { name: 'grep', id: 'tool_fixture_grep', args: { pattern: 'needle', path: searchFile }, property: 'pattern',
    text: 'Found 1 match\n\n' + searchFile + '\nLine 2: ' + searchLine },
];
const todo = { name: 'todo_write', id: todoCallId, args: { todos: todoItems }, property: 'todos', text: todoResponse };
const read = {
  name: 'read', id: 'tool_fixture_read', args: { file_path: searchFile, offset: 2, limit: 2 }, property: 'file_path',
};
const mutations = [
  { name: 'write', id: 'tool_fixture_write', args: { file_path: mutationFile, content: 'Fixture\nfrom write\n' },
    property: 'file_path', oldText: 'Fixture\nbefore', newText: 'Fixture\nfrom write' },
  { name: 'edit', id: 'tool_fixture_edit', args: { file_path: mutationFile, old_string: 'from write', new_string: 'from edit' },
    property: 'old_string', oldText: 'Fixture\nfrom write', newText: 'Fixture\nfrom edit' },
];
export const toolScenarios = {
  todo: [todo],
  search,
  'search-read': [...search, read],
  'todo-read': [todo, read],
  'read-chain': Array.from({ length: 32 }, (_, index) => ({ ...read, id: read.id + '_' + index })),
  mutations,
  directory: [{ name: 'working_directory', id: 'tool_fixture_cwd', args: {}, property: 'cd' }],
  'directory-chain': Array.from({ length: 8 }, (_, index) =>
    ({ name: 'working_directory', id: 'tool_fixture_cwd_' + index, args: {}, property: 'cd' })),
  'directory-switch': [{ name: 'working_directory', id: 'tool_fixture_cd', args: { cd: 'child' }, property: 'cd' }],
};

export function toolText(item, workspace) {
  if (item.name === 'working_directory') return item.args.cd ? join(workspace, item.args.cd) : workspace;
  if (item.name === 'write') return `<path>${join(workspace, mutationFile)}</path>\n<type>file</type>\n<content>\nUpdated file\n</content>`;
  if (item.name === 'edit') return `The file ${join(workspace, mutationFile)} has been updated successfully.`;
  if (item.name !== 'read') return item.text;
  return '<path>' + join(workspace, searchFile) + '</path>\n<type>file</type>\n<content>\n' +
    '2: ' + searchLine + '\n3: ' + lastSearchLine + '\n\n(End of file - total 3 lines)\n</content>';
}

export function messagesAnswer(input, workload = 'text', workspace, thinking = false, expectedPrompt = prompt) {
  assert.ok(JSON.stringify(input.messages).includes(expectedPrompt));
  const start = { type: 'message_start', message: { id: 'msg_fixture', type: 'message', role: 'assistant', model: input.model,
    content: [], stop_reason: null, usage: { input_tokens: 7, output_tokens: 0 } } };
  let content;
  const offset = Number(thinking);
  const prefix = thinking ? [
    { type: 'content_block_start', index: 0, content_block: { type: 'thinking', thinking: '' } },
    ...reasoningPieces.map(thinking => ({ type: 'content_block_delta', index: 0, delta: { type: 'thinking_delta', thinking } })),
    { type: 'content_block_delta', index: 0, delta: { type: 'signature_delta', signature: reasoningSignature } },
    { type: 'content_block_stop', index: 0 },
  ] : [];
  const tools = Array.isArray(workload) ? workload : toolScenarios[workload];
  if (tools) {
    for (const item of tools) {
      assert.ok(input.tools.some(tool => tool.name === item.name
        && (item.property === undefined || tool.input_schema?.properties[item.property])), item.name);
    }
    const results = input.messages.flatMap(message => message.content).filter(block => block?.type === 'tool_result');
    const sequential = workload === 'directory-chain' || workload === 'read-chain';
    const firstBatch = workload === 'search-read' ? search.length
      : sequential || workload === 'todo-read' || workload === 'mutations' ? 1 : tools.length;
    const completed = results.length;
    assert.ok(sequential ? completed <= tools.length : completed === 0 || completed === tools.length || completed === firstBatch);
    if (thinking) {
      const prior = input.messages.flatMap(message => message.content).filter(block => block.type === 'thinking');
      const expected = completed === 0 ? 0 : completed === firstBatch ? 1 : 2;
      assert.deepEqual(prior, Array.from({ length: expected }, () => ({
        type: 'thinking', thinking: reasoningPieces.join(''), signature: reasoningSignature,
      })));
    }
    for (const item of tools.slice(0, completed)) {
      const result = results.find(result => result.tool_use_id === item.id);
      assert.ok(result && result.is_error !== true, item.name);
      const text = Array.isArray(result.content)
        ? result.content.filter(block => block.type === 'text').map(block => block.text).join('')
        : result.content;
      assert.equal(text, toolText(item, workspace));
    }
    if (completed < tools.length) {
      const next = tools.slice(completed, sequential ? completed + 1 : completed === 0 ? firstBatch : tools.length);
      content = next.flatMap(({ name, id, args }, index) => [
        { type: 'content_block_start', index: index + offset, content_block: { type: 'tool_use', id, name, input: {} } },
        { type: 'content_block_delta', index: index + offset, delta: { type: 'input_json_delta', partial_json: JSON.stringify(args) } },
        { type: 'content_block_stop', index: index + offset },
      ]);
      content.push({ type: 'message_delta', delta: { stop_reason: 'tool_use' }, usage: { output_tokens: 3 } });
    }
  }
  const records = [
    start,
    ...prefix,
    ...(content ?? [
      { type: 'content_block_start', index: offset, content_block: { type: 'text', text: '' } },
      ...chunks.map((text) => ({ type: 'content_block_delta', index: offset, delta: { type: 'text_delta', text } })),
      { type: 'content_block_stop', index: offset },
      { type: 'message_delta', delta: { stop_reason: 'end_turn' }, usage: { output_tokens: 3 } },
    ]),
    { type: 'message_stop' },
  ];
  return records.map((record) => `event: ${record.type}\ndata: ${JSON.stringify(record)}\n\n`).join('');
}

if (process.env.DSHR_MESSAGES_FIXTURE === '1') {
  // The published adapter still encodes the Messages request and decodes SSE.
  globalThis.fetch = async (resource, options) => {
    const request = new Request(resource, options);
    assert.equal(request.method, 'POST');
    assert.equal(request.url, `${endpoint}/v1/messages`);
    assert.equal(request.headers.get('x-api-key'), fixtureKey);
    const input = await request.json();
    process.stderr.write(`${called}\n`);
    return new Response(messagesAnswer(input), { headers: { 'Content-Type': 'text/event-stream' } });
  };
}
