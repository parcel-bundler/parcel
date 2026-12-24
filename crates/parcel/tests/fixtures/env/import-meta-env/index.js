export default function () {
  return [
    import.meta.env.FOO,
    import.meta.env.MISSING,
    import.meta.env.MODE,
    import.meta.env.DEV,
    import.meta.env.PROD,
    import.meta.env.SSR,
    import.meta.env.BASE_URL,
    'FOO' in import.meta.env,
    Object.keys(import.meta.env).join(','),
  ];
}
