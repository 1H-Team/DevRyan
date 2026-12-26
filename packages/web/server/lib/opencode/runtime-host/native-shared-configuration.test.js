import { expect, test } from 'vitest';
import { createSharedConfiguration, readSharedConfiguration } from './native-shared-configuration.js';

const text = 'a rule that every project has. '.repeat(400);
const overWire = value => JSON.parse(JSON.stringify(value));

test('equal parts are stored once and read back as one object', () => {
  const store = createSharedConfiguration();
  const location = index => ({ directory: `/projects/${index}`, skills: [{ id: `id-${index}`, text }], agents: { builder: { system: text, rules: Array(200).fill('read') } } });
  const added = Array.from({ length: 200 }, (_, index) => store.add(location(index)));
  const wire = overWire({ shared: store.shared, values: added.map(entry => entry.written) });
  const size = Buffer.byteLength(JSON.stringify(wire));
  expect(size).toBeLessThan(2 * text.length + 200 * 200);
  expect(Math.abs(store.bytes() - size)).toBeLessThan(100);
  const read = readSharedConfiguration(wire.shared, wire.values);
  expect(read).toEqual(Array.from({ length: 200 }, (_, index) => location(index)));
  expect(added.map(entry => entry.value)).toEqual(read);
  expect(read[7].agents.builder.rules).toBe(read[199].agents.builder.rules);
});

test('keys that look like the format or like a prototype stay data', () => {
  const values = [{ $shared: 0 }, { $shared: [1] }, { $shared: { $shared: text } }, [{ $shared: 'x', other: 1 }],
    JSON.parse(`{"__proto__":{"polluted":true},"constructor":${JSON.stringify(text)}}`), null, '', text, { gone: undefined, list: [undefined] }];
  const store = createSharedConfiguration();
  const written = values.map(value => store.add(value).written);
  const read = readSharedConfiguration(overWire(store.shared), overWire(written));
  expect(JSON.stringify(read)).toBe(JSON.stringify(values));
  expect({}.polluted).toBeUndefined();
});

test('a value taken back leaves nothing behind', () => {
  const store = createSharedConfiguration();
  store.add({ first: text });
  const [bytes, shared] = [store.bytes(), overWire(store.shared)];
  store.add({ first: text, own: `${text}own` }).undo();
  expect([store.bytes(), overWire(store.shared)]).toEqual([bytes, shared]);
  const again = store.add({ own: `${text}own` });
  expect(readSharedConfiguration(store.shared, [again.written])).toEqual([{ own: `${text}own` }]);
});

test('a reference to nothing, to itself or forward is refused', () => {
  for (const [shared, values] of [[[], [{ $shared: 0 }]], [[{ $shared: 0 }], []], [[{ $shared: 1 }, 'x'], []], [['x'], [{ $shared: -1 }]], [['x'], [{ $shared: '0' }]], [{}, []]])
    expect(() => readSharedConfiguration(shared, values)).toThrow('native_shared_configuration_invalid');
});
