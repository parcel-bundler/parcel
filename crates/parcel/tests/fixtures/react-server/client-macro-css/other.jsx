"use client";
import {style} from './macro.mjs' with {type: 'macro'};

export function Other() {
  return <p className={style('blue')}>Other</p>;
}
