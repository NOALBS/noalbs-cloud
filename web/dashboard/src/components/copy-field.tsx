import { t } from "@lingui/core/macro";
import { Check, Copy, Eye, EyeOff } from "lucide-react";
import { type ReactElement, useState } from "react";
import { Button } from "@/components/ui/button";
import { Tooltip, TooltipContent, TooltipTrigger } from "@/components/ui/tooltip";
import { maskUrl } from "@/lib/secret-url";

/**
 * A read-only value with a copy button, e.g. a browser-source URL. A `secret`
 * one stays masked until revealed; Copy always copies it all.
 */
export function CopyField({
  value,
  label,
  secret = false,
  inline = false,
}: {
  value: string;
  label: string;
  secret?: boolean;
  inline?: boolean;
}) {
  const [copied, setCopied] = useState(false);
  const [revealed, setRevealed] = useState(false);
  const hidden = secret && !revealed;
  const revealLabel = hidden ? t`Show ${label}` : t`Hide ${label}`;
  const copyLabel = copied ? t`Copied` : inline ? t`Copy ${label}` : t`Copy`;
  const withTooltip = (button: ReactElement, text: string) =>
    inline ? (
      <Tooltip>
        <TooltipTrigger asChild>{button}</TooltipTrigger>
        <TooltipContent>{text}</TooltipContent>
      </Tooltip>
    ) : (
      button
    );

  const copy = async () => {
    await navigator.clipboard.writeText(value);
    setCopied(true);
    setTimeout(() => setCopied(false), 2000);
  };

  return (
    <div
      className={
        inline
          ? "inline-flex min-w-0 items-center gap-1"
          : "flex items-center gap-2 rounded-xl border bg-background py-1.5 pr-1.5 pl-3"
      }
    >
      <span className="sr-only">{label}:</span>
      <code
        className={
          inline
            ? "min-w-0 max-w-72 truncate font-mono"
            : "min-w-0 flex-1 truncate font-mono text-xs"
        }
      >
        {hidden ? maskUrl(value) : value}
      </code>
      {secret &&
        withTooltip(
          <Button
            size={inline ? "icon-xs" : "icon-sm"}
            variant="ghost"
            onClick={() => setRevealed(!revealed)}
            aria-label={revealLabel}
            aria-pressed={!hidden}
          >
            {hidden ? <Eye /> : <EyeOff />}
          </Button>,
          revealLabel,
        )}
      {withTooltip(
        <Button
          size={inline ? "icon-xs" : "sm"}
          variant={inline ? "ghost" : "outline"}
          onClick={copy}
          aria-label={inline ? copyLabel : undefined}
        >
          {copied ? <Check /> : <Copy />}
          {!inline && copyLabel}
        </Button>,
        copyLabel,
      )}
    </div>
  );
}
