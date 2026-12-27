import {version} from 'bun';
import {Database} from 'bun:sqlite';
const {jscDescribe} = require('bun:jsc');

console.log(version, Database, jscDescribe);
