import { randomUUID } from 'node:crypto';

export function mountAttachments(ctx, ownsSession) {
  const store = ctx.attachments;
  const uploads = ctx.fileUploads;
  const { uploadImageStream, uploadStream } = uploads;
  const receipts = new Map();

  // The stock HTTP route still handles the browser's streaming upload and auth.
  // The selected window stages the receipt without resuming another Agent.
  uploads.uploadStream = async ({ sessionId: selected, data, signal, name }) => {
    assertSelected(selected);
    const file = await normalize(() => store.saveFileStream({ data, signal, name }));
    signal?.throwIfAborted();
    return { receiptId: stage(selected, { type: 'file', attachment: file }), file };
  };
  uploads.uploadImageStream = async ({ sessionId: selected, data, mediaType, signal, name }) => {
    assertSelected(selected);
    const limits = store.imageLimits;
    if (!limits.mediaTypes.includes(mediaType)) {
      throw invalidAttachment('UNSUPPORTED_IMAGE_TYPE', '当前附件存储不支持此图片类型。');
    }
    const chunks = [];
    let bytes = 0;
    for await (const chunk of data) {
      signal?.throwIfAborted();
      bytes += chunk.byteLength;
      if (bytes > Math.min(limits.maxImageBytes, limits.maxMessageImageBytes)) {
        throw invalidAttachment('IMAGE_TOO_LARGE', '图片超过附件存储的大小限制。');
      }
      chunks.push(chunk);
    }
    signal?.throwIfAborted();
    const [image] = await normalize(() => store.saveImages([{
      data: Buffer.concat(chunks, bytes), mediaType, ...(name === undefined ? {} : { name }),
    }]));
    signal?.throwIfAborted();
    return { receiptId: stage(selected, { type: 'image', attachment: image, encodedBytes: bytes }), image };
  };

  function assertSelected(selected) {
    if (!ownsSession(selected)) {
      throw remoteError('session/not-found', '当前窗口的会话已更改。', { sessionId: selected });
    }
  }

  function stage(sessionId, part) {
    const receiptId = randomUUID();
    receipts.set(receiptId, { sessionId, part });
    return receiptId;
  }

  async function normalize(operation) {
    try {
      return await operation();
    } catch (error) {
      if (store.isAttachmentError(error)) throw invalidAttachment(error.code, error.message);
      throw error;
    }
  }

  return {
    async submit(sessionId, requestId, content, deliver) {
      const reserved = new Map();
      let result;
      try {
        const input = content.map((part) => {
          if (part.type !== 'file') return part;
          const entry = receipts.get(part.receiptId);
          if (!entry || entry.sessionId !== sessionId || (entry.requestId !== undefined && entry.requestId !== requestId)) {
            throw invalidAttachment('FILE_NOT_STAGED', '附件的上传回执已经失效或属于其他会话。');
          }
          entry.requestId = requestId;
          reserved.set(part.receiptId, entry);
          return entry.part;
        });
        const admitted = await normalize(() => store.admitPromptContent(input));
        result = await deliver(admitted);
        return result;
      } finally {
        for (const [id, entry] of reserved) {
          if (result === 'accepted' || typeof result?.childPrompt === 'string') receipts.delete(id);
          else delete entry.requestId;
        }
      }
    },
    async admitCommand(sessionId, content) {
      const input = content.map((part) => {
        if (part.type !== 'file') return part;
        const entry = receipts.get(part.receiptId);
        if (entry?.sessionId !== sessionId || entry.part.type !== 'file') {
          throw invalidAttachment('ATTACHMENT_NOT_FOUND', 'File upload receipt is unknown for this session.');
        }
        return entry.part;
      });
      return normalize(() => store.admitPromptContent(input));
    },
    dispose() {
      uploads.uploadImageStream = uploadImageStream;
      uploads.uploadStream = uploadStream;
      receipts.clear();
    },
  };
}

function remoteError(code, message, details) {
  return Object.assign(new Error(message), { isDSHRemoteError: true, code, details });
}

function invalidAttachment(reason, message) {
  return remoteError('session/attachment-invalid', message, { reason });
}
