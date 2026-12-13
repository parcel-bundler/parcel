// TanStack Start's default browser entry, which `src/client.tsx` replaces.
import {StrictMode, startTransition} from 'react';
import {hydrateRoot} from 'react-dom/client';
import {StartClient} from '@tanstack/react-start/client';

startTransition(() => {
  hydrateRoot(
    document,
    <StrictMode>
      <StartClient />
    </StrictMode>,
  );
});
