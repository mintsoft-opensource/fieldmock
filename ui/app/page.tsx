'use client';

import { useEffect, useState } from 'react';
import { App } from '@/components/App';
import { Preferences } from '@/lib/preferences';

export default function Page() {
  const [ready, setReady] = useState(false);
  useEffect(() => setReady(true), []);
  return ready ? (
    <Preferences>
      <App />
    </Preferences>
  ) : null;
}
