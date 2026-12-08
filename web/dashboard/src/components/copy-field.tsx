import { t } from "@lingui/core/macro";
import { Check, Copy, Eye, EyeOff } from "lucide-react";
import { useState } from "react";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { maskUrl } from "@/lib/secret-url";

/**
 * A read-only value with a copy button, e.g. a browser-source URL. A `secret`
 * one stays masked until revealed; Copy always copies it all.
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
    <div className="flex items-center gap-2 rounded-xl border bg-background p-1.5">
      <Input
        type="text"
        readOnly
        aria-label={label}
        value={hidden ? maskUrl(value) : value}
        className="h-8 flex-1 border-0 px-1.5 font-mono shadow-none dark:bg-transparent"
      />
      {secret && (
        <Button
          type="button"
          size="icon-sm"
          variant="ghost"
          onClick={() => setRevealed(!revealed)}
          aria-label={hidden ? t`Show ${label}` : t`Hide ${label}`}
          aria-pressed={!hidden}
        >
          {hidden ? <Eye /> : <EyeOff />}
        </Button>
      )}
      <Button type="button" size="sm" variant="outline" onClick={copy}>
        {copied ? <Check /> : <Copy />}
        {copied ? t`Copied` : t`Copy`}
      </Button>
    </div>
  );
}
