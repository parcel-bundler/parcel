import {saveAction, format, edit} from './barrel';
import {remove} from './reexported';

const isReference = fn => fn.$$typeof === Symbol.for('react.server.reference');

output = [
  isReference(saveAction) && saveAction.$$id.endsWith('#save'),
  isReference(edit) && edit.$$id.endsWith('#edit'),
  isReference(remove) && remove.$$id.endsWith('#remove'),
  // Both come from the module with the directive, which `loadServerAction` finds them by.
  edit.$$id.split('#')[0] === remove.$$id.split('#')[0],
  format(1),
];
