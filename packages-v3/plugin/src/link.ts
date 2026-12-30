// Generated code: the code of a module a linker or resolver generates from the bundle graph. It
// refers to assets and bundles, whose final ids and names Parcel only knows once it packages the
// importer, by holding them as parts rather than as text, so nothing is ever parsed out of a string.
import type {Asset, Bundle} from './types';

// Parcel reads generated code and its parts through these symbols, which every copy of this package
// agrees on.
const CODE = Symbol.for('parcel.code');
const PART = Symbol.for('parcel.code.part');

type PartKind =
  | 'importSymbol'
  | 'require'
  | 'assetId'
  | 'bundleName'
  | 'bundleUrl'
  | 'importMap'
  | 'quote';

/** Something generated code can contain: text, a part, or more generated code. */
export type GeneratedCodeValue =
  | string
  | number
  | CodePart
  | GeneratedCode
  | Array<GeneratedCodeValue>;

function misuse(): never {
  throw callerError(
    new TypeError(
      'Generated code cannot be converted to a string, because the ids and names it refers to are only ' +
        'known when Parcel packages it. Build it with the code`...` tag, and use quote() for a string literal of it.',
    ),
  );
}

/** Drops this module's frames from the error's stack, so it's reported where the plugin erred. */
function callerError<T extends Error>(error: T): T {
  let stack = error.stack;
  if (typeof stack !== 'string') {
    return error;
  }
  let frames = stack.split('\n');
  let file = (line: string) =>
    /\(?([^()\s]+):\d+:\d+\)?$/.exec(line.trim())?.[1];
  let own = frames.map(file).find(Boolean);
  let rest = frames.filter(line => !own || file(line) !== own);
  if (rest.length < frames.length) {
    try {
      Object.defineProperty(error, 'stack', {
        value: rest.join('\n'),
        configurable: true,
        writable: true,
      });
    } catch {
      // Keep the original stack.
    }
  }
  return error;
}

/** A reference to an asset or bundle in generated code, created by the functions below. */
export class CodePart {
  constructor(kind: PartKind, value: unknown) {
    Object.defineProperty(this, PART, {value: Object.freeze([kind, value])});
    Object.freeze(this);
  }

  toString(): never {
    return misuse();
  }
  valueOf(): never {
    return misuse();
  }
  toJSON(): never {
    return misuse();
  }
}

/** The code of a module a linker or resolver generates. Create it with the `code` tag. */
export class GeneratedCode {
  constructor(parts: Array<string | CodePart>) {
    Object.defineProperty(this, CODE, {value: Object.freeze(parts)});
    Object.freeze(this);
  }

  toString(): never {
    return misuse();
  }
  valueOf(): never {
    return misuse();
  }
  toJSON(): never {
    return misuse();
  }
}

function append(parts: Array<string | CodePart>, value: GeneratedCodeValue) {
  if (typeof value === 'string' || typeof value === 'number') {
    let text = String(value);
    let last = parts.length - 1;
    if (last >= 0 && typeof parts[last] === 'string') {
      parts[last] += text;
    } else if (text) {
      parts.push(text);
    }
  } else if (
    value instanceof GeneratedCode ||
    (typeof value === 'object' && value !== null && CODE in value)
  ) {
    for (let part of (value as any)[CODE] as Array<string | CodePart>) {
      append(parts, part);
    }
  } else if (
    value instanceof CodePart ||
    (typeof value === 'object' && value !== null && PART in value)
  ) {
    parts.push(value as CodePart);
  } else if (Array.isArray(value)) {
    for (let item of value) {
      append(parts, item);
    }
  } else {
    throw callerError(
      new TypeError(
        `Cannot interpolate ${value === null ? 'null' : typeof value} into generated code. ` +
          'Interpolate strings, numbers, generated code, or parts such as importSymbol(asset, name).',
      ),
    );
  }
}

/**
 * A tag for generated code. Interpolated strings and numbers are code, as in a template literal, and
 * interpolated parts and generated code are kept as they are, e.g.
 * ``code`exports.id = ${assetId(asset)};` ``.
 */
export function code(
  strings: TemplateStringsArray,
  ...values: Array<GeneratedCodeValue>
): GeneratedCode {
  let parts: Array<string | CodePart> = [];
  strings.forEach((string, i) => {
    append(parts, string);
    if (i < values.length) {
      append(parts, values[i]);
    }
  });
  return new GeneratedCode(parts);
}

/** Joins generated code (or text) with a separator, like `Array.prototype.join`. */
export function join(
  values: Iterable<GeneratedCodeValue>,
  separator = '',
): GeneratedCode {
  let parts: Array<string | CodePart> = [];
  let first = true;
  for (let value of values) {
    if (!first) {
      append(parts, separator);
    }
    append(parts, value);
    first = false;
  }
  return new GeneratedCode(parts);
}

function object(value: unknown, what: string, fn: string): void {
  if (value == null || typeof value !== 'object') {
    throw callerError(
      new TypeError(
        `${fn}() expects ${what}, got ${value === null ? 'null' : typeof value}`,
      ),
    );
  }
}

/**
 * An expression for the asset's export `name`, e.g. a symbol from
 * `BundleGraph.getDependencySymbols`, or its whole exports object for `'*'`. Like an import, it
 * evaluates the asset before the generated module, however many symbols are imported from it, and
 * loads the asset's bundle first.
 */
export function importSymbol(asset: Asset, name: string): CodePart {
  object(asset, 'an Asset', 'importSymbol');
  if (typeof name !== 'string') {
    throw callerError(
      new TypeError(
        `importSymbol() expects the name of an export, got ${name === null ? 'null' : typeof name}`,
      ),
    );
  }
  return new CodePart('importSymbol', Object.freeze([asset, name]));
}

/**
 * An expression that evaluates the asset where it's written, and returns its exports object, e.g.
 * for a registry that loads modules when they're needed. Use `importSymbol` to use an export. The
 * object only has exports that something else in the graph uses.
 *
 * Parcel makes sure the asset's bundle is loaded before the module runs. An asset that uses top-level await is evaluated first too, but only a module that
 * replaces a static import can require one.
 */
export function requireAsset(asset: Asset): CodePart {
  object(asset, 'an Asset', 'requireAsset');
  return new CodePart('require', asset);
}

/** A string literal of the asset's id, which it keeps in the output, e.g. to load it by id later. */
export function assetId(asset: Asset): CodePart {
  object(asset, 'an Asset', 'assetId');
  return new CodePart('assetId', asset);
}

/** A string literal of the bundle's final name, relative to its target's dist directory. */
export function bundleName(bundle: Bundle): CodePart {
  object(bundle, 'a Bundle', 'bundleName');
  return new CodePart('bundleName', bundle);
}

/** A string literal of the bundle's final URL. */
export function bundleUrl(bundle: Bundle): CodePart {
  object(bundle, 'a Bundle', 'bundleUrl');
  return new CodePart('bundleUrl', bundle);
}

/**
 * An object literal mapping the stable keys of the bundles whose final names differ from them
 * (i.e. content hashed ones) to their final names.
 */
export function importMap(bundles: Iterable<Bundle>): CodePart {
  let list = Array.from(bundles);
  list.forEach(bundle => object(bundle, 'Bundles', 'importMap'));
  return new CodePart('importMap', list);
}

/** A string literal of the generated code, once the ids and names it refers to are filled in. */
export function quote(value: GeneratedCodeValue): CodePart {
  return new CodePart(
    'quote',
    value instanceof GeneratedCode ? value : code`${value}`,
  );
}
