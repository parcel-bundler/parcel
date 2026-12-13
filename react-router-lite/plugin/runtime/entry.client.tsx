// React Router's default entry.client, copied unmodified from @react-router/dev@8.5.4 (dist/config/defaults). The plugin uses it when the app has none.
import { startTransition, StrictMode } from "react";
import { hydrateRoot } from "react-dom/client";
import { HydratedRouter } from "react-router/dom";

startTransition(() => {
  hydrateRoot(
    document,
    <StrictMode>
      <HydratedRouter />
    </StrictMode>,
  );
});
