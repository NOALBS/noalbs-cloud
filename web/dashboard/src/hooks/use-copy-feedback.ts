import { useEffect, useRef, useState } from "react";

export function useCopyFeedback(value: string) {
  const [copied, setCopied] = useState(false);
  const mounted = useRef(false);
  const timer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);

  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
      clearTimeout(timer.current);
    };
  }, []);

  const copy = async () => {
    await navigator.clipboard.writeText(value);
    if (!mounted.current) return;
    clearTimeout(timer.current);
    setCopied(true);
    timer.current = setTimeout(() => setCopied(false), 2000);
  };

  return { copied, copy };
}
