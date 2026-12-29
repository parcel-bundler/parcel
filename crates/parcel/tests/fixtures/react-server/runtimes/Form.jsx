'use client';
import {save} from './actions.js';
export function Form() {
  return <form action={save} />;
}
