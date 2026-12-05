// Linked code: the code of a module a linker generates. It refers to assets and bundles, whose
// final ids and names Parcel only knows once it packages the importer, by holding them as parts
// rather than as text, so nothing is ever parsed out of a string.
import type {Asset, Bundle} from './types';

// Parcel reads linked code and its parts through these symbols, which every copy of this package
// agrees on.
const CODE = Symbol.for('parcel.link.code');
const PART = Symbol.for('parcel.link.part');

type PartKind =
  | 'require'
  | 'assetId'
  | 'bundleName'
  | 'bundleUrl'
  | 'importMap'
  | 'quote';

/** Something linked code can contain: text, a part, or more linked code. */
export type LinkedCodeValue =
  | string
  | number
  | LinkPart
  | LinkedCode
  | Array<LinkedCodeValue>;

function misuse(): never {
  throw callerError(
    new TypeError(
      'Linked code cannot be converted to a string, because the ids and names it refers to are only ' +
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

/** A reference to an asset or bundle in linked code, created by the functions below. */
export class LinkPart {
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

/** The code of a module a linker generates. Create it with the `code` tag. */
export class LinkedCode {
  constructor(parts: Array<string | LinkPart>) {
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

function append(parts: Array<string | LinkPart>, value: LinkedCodeValue) {
  if (typeof value === 'string' || typeof value === 'number') {
    let text = String(value);
    let last = parts.length - 1;
    if (last >= 0 && typeof parts[last] === 'string') {
      parts[last] += text;
    } else if (text) {
      parts.push(text);
    }
  } else if (
    value instanceof LinkedCode ||
    (typeof value === 'object' && value !== null && CODE in value)
  ) {
    for (let part of (value as any)[CODE] as Array<string | LinkPart>) {
      append(parts, part);
    }
  } else if (
    value instanceof LinkPart ||
    (typeof value === 'object' && value !== null && PART in value)
  ) {
    parts.push(value as LinkPart);
  } else if (Array.isArray(value)) {
    for (let item of value) {
      append(parts, item);
    }
  } else {
    throw callerError(
      new TypeError(
        `Cannot interpolate ${value === null ? 'null' : typeof value} into linked code. ` +
          'Interpolate strings, numbers, linked code, or parts such as requireAsset(asset).',
      ),
    );
  }
}

/**
 * A tag for linked code. Interpolated strings and numbers are code, as in a template literal, and
 * interpolated parts and linked code are kept as they are, e.g.
 * ``code`exports.id = ${assetId(asset)};` ``.
 */
export function code(
  strings: TemplateStringsArray,
  ...values: Array<LinkedCodeValue>
): LinkedCode {
  let parts: Array<string | LinkPart> = [];
  strings.forEach((string, i) => {
    append(parts, string);
    if (i < values.length) {
      append(parts, values[i]);
    }
  });
  return new LinkedCode(parts);
}

/** Joins linked code (or text) with a separator, like `Array.prototype.join`. */
export function join(
  values: Iterable<LinkedCodeValue>,
  separator = '',
): LinkedCode {
  let parts: Array<string | LinkPart> = [];
  let first = true;
  for (let value of values) {
    if (!first) {
      append(parts, separator);
    }
    append(parts, value);
    first = false;
  }
  return new LinkedCode(parts);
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
 * An expression for the asset's exports. Parcel makes sure the asset is loaded and, if it uses
 * top-level await, evaluated before the module runs.
 */
export function requireAsset(asset: Asset): LinkPart {
  object(asset, 'an Asset', 'requireAsset');
  return new LinkPart('require', asset);
}

/** A string literal of the asset's id, which it keeps in the output, e.g. to load it by id later. */
export function assetId(asset: Asset): LinkPart {
  object(asset, 'an Asset', 'assetId');
  return new LinkPart('assetId', asset);
}

/** A string literal of the bundle's final name, relative to its target's dist directory. */
export function bundleName(bundle: Bundle): LinkPart {
  object(bundle, 'a Bundle', 'bundleName');
  return new LinkPart('bundleName', bundle);
}

/** A string literal of the bundle's final URL. */
export function bundleUrl(bundle: Bundle): LinkPart {
  object(bundle, 'a Bundle', 'bundleUrl');
  return new LinkPart('bundleUrl', bundle);
}

/**
 * An object literal mapping the stable keys of the bundles whose final names differ from them
 * (i.e. content hashed ones) to their final names.
 */
export function importMap(bundles: Iterable<Bundle>): LinkPart {
  let list = Array.from(bundles);
  list.forEach(bundle => object(bundle, 'Bundles', 'importMap'));
  return new LinkPart('importMap', list);
}

/** A string literal of the linked code, once the ids and names it refers to are filled in. */
export function quote(value: LinkedCodeValue): LinkPart {
  return new LinkPart(
    'quote',
    value instanceof LinkedCode ? value : code`${value}`,
  );
}
