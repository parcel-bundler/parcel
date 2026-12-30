"use client";
import {style} from './macro.mjs' with {type: 'macro'};

export function Client() {
  return <p className={style('red')}>Client</p>;
}
