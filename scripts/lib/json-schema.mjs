// A small JSON Schema (draft-07) checker, written for the winget manifest schemas pinned in
// packaging/winget/schemas/ (scripts/validate-packages.mjs). It is NOT a general validator: it knows exactly the
// keywords those schemas use and THROWS on any other keyword, so a schema it cannot judge is never silently
// treated as "valid". No dependencies (Node 18+).
//
//   validate(schema, data) -> array of "path: problem" strings (empty: valid)
//
// Supported: type (one name or a list), enum, const, not, oneOf, $ref ("#/definitions/..."), properties, required,
// items, minItems, maxItems, uniqueItems, minLength, maxLength, pattern, minimum, maximum, and format "date" ("long"
// is a number-size hint and ignored). Annotations (title, description, default, $id, $schema, definitions) are
// ignored. Beyond the spec, `strictProperties` (default true) reports an object key that a schema declared `type: object`
// with `properties` does not list: the winget schemas do not say `additionalProperties: false`, but winget itself rejects unknown fields.

const ANNOTATIONS = new Set(["title", "description", "default", "$id", "$schema", "definitions", "format"]);
const KEYWORDS = new Set([...ANNOTATIONS, "type", "enum", "const", "not", "oneOf", "$ref", "properties", "required", "items", "minItems", "maxItems", "uniqueItems", "minLength", "maxLength", "pattern", "minimum", "maximum"]);
const KNOWN_FORMATS = new Set(["date", "long"]);

const typeOf = (v) => (v === null ? "null" : Array.isArray(v) ? "array" : Number.isInteger(v) ? "integer" : typeof v);
const isType = (v, t) => (t === "number" ? typeof v === "number" : t === "integer" ? Number.isInteger(v) : typeOf(v) === t);
const same = (a, b) => JSON.stringify(a) === JSON.stringify(b);

export function validate(root, data, { strictProperties = true } = {}) {
  const problems = [];
  const resolve = (ref) => {
    const m = /^#\/definitions\/([A-Za-z0-9_]+)$/.exec(ref);
    const def = m && root.definitions?.[m[1]];
    if (!def) throw new Error(`json-schema: cannot resolve $ref ${ref}`);
    return def;
  };
  /** Problems of `data` against `schema`, as strings, without touching `problems`. */
  const check = (schema, value, path) => {
    const out = [];
    const bad = (m) => out.push(`${path || "(root)"}: ${m}`);
    for (const k of Object.keys(schema)) if (!KEYWORDS.has(k)) throw new Error(`json-schema: unsupported keyword '${k}' at ${path || "(root)"}: this checker only knows the keywords the winget schemas use`);
    if (schema.format !== undefined && !KNOWN_FORMATS.has(schema.format)) throw new Error(`json-schema: unsupported format '${schema.format}' at ${path || "(root)"}`);
    if (schema.$ref !== undefined) out.push(...check(resolve(schema.$ref), value, path));
    if (schema.type !== undefined) {
      const types = Array.isArray(schema.type) ? schema.type : [schema.type];
      if (!types.some((t) => isType(value, t))) { bad(`expected ${types.join(" or ")}, got ${typeOf(value)}`); return out; }
    }
    if (value === null) return out; // the schemas allow null where they say ["string","null"]; no other keyword applies to it
    if (schema.enum && !schema.enum.some((e) => same(e, value))) bad(`${JSON.stringify(value)} is not one of ${JSON.stringify(schema.enum)}`);
    if (schema.const !== undefined && !same(schema.const, value)) bad(`must be ${JSON.stringify(schema.const)}, got ${JSON.stringify(value)}`);
    if (schema.not && check(schema.not, value, path).length === 0) bad(`${JSON.stringify(value)} is not allowed here`);
    if (schema.oneOf) {
      const n = schema.oneOf.filter((s) => check(s, value, path).length === 0).length;
      if (n !== 1) bad(`must match exactly one alternative, matches ${n}`);
    }
    if (typeof value === "string") {
      if (schema.minLength !== undefined && value.length < schema.minLength) bad(`shorter than ${schema.minLength} characters`);
      if (schema.maxLength !== undefined && value.length > schema.maxLength) bad(`longer than ${schema.maxLength} characters (${value.length})`);
      if (schema.pattern !== undefined && !new RegExp(schema.pattern).test(value)) bad(`${JSON.stringify(value)} does not match ${schema.pattern}`);
      if (schema.format === "date" && !/^\d{4}-\d{2}-\d{2}$/.test(value)) bad(`${JSON.stringify(value)} is not a date (YYYY-MM-DD)`);
    }
    if (typeof value === "number") {
      if (schema.minimum !== undefined && value < schema.minimum) bad(`${value} is below ${schema.minimum}`);
      if (schema.maximum !== undefined && value > schema.maximum) bad(`${value} is above ${schema.maximum}`);
    }
    if (Array.isArray(value)) {
      if (schema.minItems !== undefined && value.length < schema.minItems) bad(`fewer than ${schema.minItems} items`);
      if (schema.maxItems !== undefined && value.length > schema.maxItems) bad(`more than ${schema.maxItems} items`);
      if (schema.uniqueItems && new Set(value.map((v) => JSON.stringify(v))).size !== value.length) bad("items are not unique");
      if (schema.items) value.forEach((v, i) => out.push(...check(schema.items, v, `${path}[${i}]`)));
    }
    if (typeof value === "object" && !Array.isArray(value)) {
      for (const r of schema.required ?? []) if (value[r] === undefined) bad(`missing required key ${r}`);
      const props = schema.properties ?? {};
      // Only a schema that says it is an object lists all its keys; a oneOf alternative lists just the one it needs.
      const declaresObject = !!schema.properties && [].concat(schema.type ?? []).includes("object");
      for (const [k, v] of Object.entries(value)) {
        if (props[k]) out.push(...check(props[k], v, path ? `${path}.${k}` : k));
        else if (strictProperties && declaresObject) bad(`unknown key ${k}`);
      }
    }
    return out;
  };
  problems.push(...check(root, data, ""));
  return problems;
}
