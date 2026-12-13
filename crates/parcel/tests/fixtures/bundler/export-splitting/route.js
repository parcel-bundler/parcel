import {read} from './database';
import {render, save} from './helpers';
function format() { return 'client view ' + render(); }
export default function View() { return format(); }
export const action = () => 'server action ' + save() + ' ' + read();
function identity() { return 'shared identity'; }
export function left() { return identity; }
export function right() { return identity; }
export function unused() { return 'dead export'; }
