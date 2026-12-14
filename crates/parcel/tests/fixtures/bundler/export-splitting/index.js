module.exports = async () => {
  const a = await import('./client');
  const b = await import('./server');
  return [a.run(), b.run(), a.sharedRef() === b.sharedRef()];
};
