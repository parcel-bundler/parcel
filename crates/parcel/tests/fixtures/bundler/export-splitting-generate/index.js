import registry from 'virtual:registry';

module.exports = async () => {
  const a = await import('./a.js');
  const b = await import('./b.js');
  return [a.default, b.default, registry];
};
