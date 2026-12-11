// The candidate protocol's hub events (BH10; design file 31 §5.2: `GET /events` on the control port
// is an SSE stream of hub publications as `{seq, event}`). A candidate writes one SSE item per
// publication, `data: {"seq":<the exchange's seq, or null>,"event":{"channel":<name>,"payload":<value>}}`
// followed by a blank line, in the order it published them; its `/quiescent?seq=n` answer carries
// `events`: how many it published for exchange n, so the driver knows when the stream has delivered
// them all (the stream and the control answer travel on two connections). The driver never trusts
// the count to say there are no more: an item for an exchange whose effects were already taken is a
// late effect (driver.mjs).
//
// encodeEvent and createEventLog are the writer's side (the JS candidate adapter); createEventReader
// is the reader's (arms.mjs).

/** One SSE item for one publication. */
export const encodeEvent = (seq, event) => `data: ${JSON.stringify({ seq: Number.isInteger(seq) ? seq : null, event })}\n\n`;

/**
 * The writer's log: every publication in order, the count per exchange, and the streams to write
 * them to (a stream opened later is first sent everything published so far).
 */
export function createEventLog() {
  const items = [];
  const counts = new Map();
  const streams = new Set();
  return {
    publish(seq, channel, payload) {
      let copy;
      try { copy = JSON.parse(JSON.stringify(payload ?? null)); } catch { copy = { unserialisable: String(payload) }; }
      const event = { channel: String(channel), payload: copy };
      const text = encodeEvent(seq, event);
      items.push(text);
      if (Number.isInteger(seq)) counts.set(seq, (counts.get(seq) ?? 0) + 1);
      for (const stream of streams) stream.write(text);
    },
    countFor: (seq) => counts.get(seq) ?? 0,
    attach(stream) { for (const text of items) stream.write(text); streams.add(stream); stream.on('close', () => streams.delete(stream)); },
  };
}

/**
 * The reader of one candidate's /events stream: `feed(text)` with each chunk as it arrives; `take()`
 * returns every item read since the last take (`[{ seq, event }]`, in stream order); `waitFor(seq, n,
 * ms)` resolves true once n items for `seq` have been read in all (false when `ms` passed first).
 * A line that is not an item of the protocol is kept as `{ malformed: <text> }`.
 */
export function createEventReader() {
  let buffer = '';
  const items = [];
  let taken = 0;
  const seen = new Map();
  const waiters = new Set();
  const wake = () => { for (const waiter of [...waiters]) if ((seen.get(waiter.seq) ?? 0) >= waiter.count) { waiters.delete(waiter); waiter.resolve(true); } };
  return {
    feed(chunk) {
      buffer += chunk;
      let end = buffer.indexOf('\n\n');
      while (end >= 0) {
        const block = buffer.slice(0, end);
        buffer = buffer.slice(end + 2);
        const data = block.split('\n').filter((line) => line.startsWith('data:')).map((line) => line.slice(5).replace(/^ /, '')).join('\n');
        if (data) {
          let item;
          try { item = JSON.parse(data); } catch { item = null; }
          if (item && typeof item === 'object' && (item.seq === null || Number.isInteger(item.seq)) && item.event && typeof item.event.channel === 'string') {
            items.push({ seq: item.seq, event: { channel: item.event.channel, payload: item.event.payload } });
            if (Number.isInteger(item.seq)) seen.set(item.seq, (seen.get(item.seq) ?? 0) + 1);
          } else items.push({ malformed: data.slice(0, 400) });
        }
        end = buffer.indexOf('\n\n');
      }
      wake();
    },
    take() { const fresh = items.slice(taken); taken = items.length; return fresh; },
    received: (seq) => seen.get(seq) ?? 0,
    waitFor(seq, count, ms) {
      if ((seen.get(seq) ?? 0) >= count) return Promise.resolve(true);
      return new Promise((resolve) => {
        const waiter = { seq, count, resolve };
        waiters.add(waiter);
        const timer = setTimeout(() => { if (waiters.delete(waiter)) resolve(false); }, ms);
        timer.unref?.();
      });
    },
  };
}
