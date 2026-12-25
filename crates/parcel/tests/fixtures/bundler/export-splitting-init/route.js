import './setup';
import {record} from './factory';
record('start');
const state = record('shared state');
export function left() { return ['left only', state]; }
export function right() { return ['right only', state]; }
class Marker {
  static field = record('field');
}
record('end');
