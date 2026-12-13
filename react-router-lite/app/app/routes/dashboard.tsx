import {Outlet} from 'react-router';

// A pathless layout route: it wraps its child routes without adding to their URLs.
export default function Dashboard() {
  return (
    <section className="dashboard">
      <p className="layout-label">Dashboard layout</p>
      <Outlet />
    </section>
  );
}
