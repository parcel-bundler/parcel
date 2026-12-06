'use server';

// Runs only on the server: browsers get proxies that call these through `/_server`.
let count = 0;

export async function getCount() {
  return count;
}

export async function increment(by: number) {
  count += by;
  return count;
}
