import {Component} from './route';
const result = Component({name: 'example'});
export function render() { return result[0]; }
export const token = result[1];
export const fn = result[2];
