import { Badge } from "@/components/ui/badge";

/** What sort of server or feed something is, e.g. "MediaMTX" or "Shared feed". */
export function KindBadge({ label }: { label: string }) {
  return (
    <Badge className="bg-primary-soft text-[11px] tracking-wider text-primary-soft-foreground uppercase">
      {label}
    </Badge>
  );
}
