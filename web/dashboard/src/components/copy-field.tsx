import { t } from "@lingui/core/macro";
import { Check, Copy, Eye, EyeOff } from "lucide-react";
import { useState } from "react";
import { Button } from "@/components/ui/button";
import { maskUrl } from "@/lib/secret-url";
import { cn } from "@/lib/utils";

/**
 * A read-only value with a copy button, e.g. a browser-source URL. A `secret`
 * one shows only its scheme and host until revealed; Copy always copies it all.
 */
export function CopyField({
  value,
  label,
  secret = false,
}: {
  value: string;
  label: string;
  secret?: boolean;
}) {
  const [copied, setCopied] = useState(false);
  const [revealed, setRevealed] = useState(false);
  const hidden = secret && !revealed;

  const copy = async () => {
    await navigator.clipboard.writeText(value);
    setCopied(true);
    setTimeout(() => setCopied(false), 2000);
  };

  return (
    <div
      className="flex items-center gap-2 rounded-xl border bg-background py-1.5 pr-1.5 pl-3"
      data-revealed={secret && revealed ? "" : undefined}
    >
      <span className="sr-only">{label}:</span>
      <code
        className={cn(
          "min-w-0 flex-1 font-mono text-xs whitespace-nowrap",
          hidden ? "truncate" : "overflow-x-auto [scrollbar-width:thin]",
        )}
        tabIndex={hidden ? undefined : 0}
      >
        {hidden ? maskUrl(value) : value}
      </code>
      {secret && (
        <Button
          size="icon-sm"
          variant="ghost"
          onClick={() => setRevealed(!revealed)}
          aria-label={hidden ? t`Show ${label}` : t`Hide ${label}`}
          aria-pressed={!hidden}
        >
          {hidden ? <Eye /> : <EyeOff />}
        </Button>
      )}
      <Button size="sm" variant="outline" onClick={copy}>
        {copied ? <Check /> : <Copy />}
        {copied ? t`Copied` : t`Copy`}
      </Button>
    </div>
  );
}
