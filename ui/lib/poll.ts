import { useEffect, useRef } from 'react';

/** 앞 요청이 끝난 뒤에 다음 요청을 보낸다. */
export function usePoll(run: () => Promise<unknown>, every: number, active = true) {
  const latest = useRef(run);
  useEffect(() => {
    latest.current = run;
  });
  useEffect(() => {
    if (!active) return;
    let stopped = false;
    let timer: ReturnType<typeof setTimeout>;
    const loop = async () => {
      await latest.current().catch(() => {});
      if (!stopped) timer = setTimeout(loop, every);
    };
    void loop();
    return () => {
      stopped = true;
      clearTimeout(timer);
    };
  }, [every, active]);
}
