export const load = () => 'reassigned load';
let value = 'first';
export default value;
value = 'second';
export {value};
