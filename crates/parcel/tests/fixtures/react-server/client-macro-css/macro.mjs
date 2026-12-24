export function style(color) {
  let name = 'c-' + color;
  this.addAsset({type: 'css', content: `.${name} { color: ${color} }`});
  return name;
}
