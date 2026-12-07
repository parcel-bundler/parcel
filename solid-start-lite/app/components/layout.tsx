import Nav from "./nav";
import type {JSX} from 'solid-js';

export default function Layout({children}: {children: JSX.Element}) {
  return (
    <>
      <Nav />
      {children}
    </>
  )
}
