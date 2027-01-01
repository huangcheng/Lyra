// @vitest-environment node
import { readFileSync } from 'node:fs';
import { load } from 'js-yaml';
import { expect, it } from 'vitest';

// Strict YAML parsing rejects duplicate path keys before they can hide methods.
const spec = load(readFileSync(new URL('../../docs/openapi/api-v1.yaml', import.meta.url), 'utf8'));

it('keeps account creation and PIM write operations in the public contract', () => {
  for (const path of [
    'accounts',
    'contacts',
    'accounts/{account_id}/pim/discover',
    'calendars/{id}/events',
  ]) {
    expect(spec.paths[`/api/v1/${path}`].post, path).toBeDefined();
  }
});

it('resolves component references and matches path parameters to URL templates', () => {
  function resolve(ref) {
    const target = ref
      .slice(2)
      .split('/')
      .reduce((node, key) => node?.[key], spec);
    expect(target, ref).toBeDefined();
    return target;
  }
  JSON.stringify(spec, (key, value) => {
    if (key === '$ref') resolve(value);
    return value;
  });
  for (const [path, item] of Object.entries(spec.paths)) {
    const names = Array.from(path.matchAll(/\{([^}]+)\}/g), ([, name]) => name).sort();
    for (const [method, operation] of Object.entries(item)) {
      if (!operation.responses) continue;
      const actual = [...(item.parameters ?? []), ...(operation.parameters ?? [])]
        .map((param) => (param.$ref ? resolve(param.$ref) : param))
        .filter((param) => param.in === 'path' && param.required)
        .map((param) => param.name)
        .sort();
      expect(actual, `${method} ${path}`).toEqual(names);
    }
  }
});
