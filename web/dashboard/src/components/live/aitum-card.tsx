import { t } from "@lingui/core/macro";
import { Trans } from "@lingui/react/macro";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useEffect, useId, useRef, useState } from "react";
import { toast } from "sonner";
import { api, unwrap } from "@/api/client";
import type { components } from "@/api/schema";
import { Button } from "@/components/ui/button";
import { Switch } from "@/components/ui/switch";
import { errorMessage } from "@/lib/errors";
import { formatKbps } from "@/lib/live-format";
import { Pane } from "./pane";

type Output = components["schemas"]["Destination"];
type Stats = NonNullable<Output["stats"]>;
type Path = { workspace_id: string; switcher_id: string };

export function AitumCard({
  path,
  connected,
  streaming,
  canControl,
  canManage,
}: {
  path: Path;
  connected: boolean;
  streaming: boolean;
  canControl: boolean;
  canManage: boolean;
}) {
  const id = useId();
  const queryClient = useQueryClient();
  const queryKey = ["aitum-destinations", path.workspace_id, path.switcher_id] as const;
  const destinations = useQuery({
    queryKey,
    queryFn: () =>
      unwrap(
        api.GET("/workspaces/{workspace_id}/switchers/{switcher_id}/aitum/destinations", {
          params: { path },
        }),
      ),
    enabled: connected,
    refetchInterval: connected ? (streaming ? 3000 : 10000) : false,
    retry: false,
  });
  const refresh = () => queryClient.invalidateQueries({ queryKey });
  const onError = (error: unknown) => toast.error(errorMessage(error));
  const toggle = useMutation({
    mutationFn: (body: { name: string; enabled: boolean }) =>
      unwrap(
        api.PUT("/workspaces/{workspace_id}/switchers/{switcher_id}/aitum/destinations", {
          params: { path },
          body,
        }),
      ),
    onSuccess: refresh,
    onError,
  });
  const stream = useMutation({
    mutationFn: async (body: { name: string; active: boolean }) => {
      const result = await api.POST(
        "/workspaces/{workspace_id}/switchers/{switcher_id}/aitum/stream",
        {
          params: { path },
          body,
        },
      );
      await unwrap(Promise.resolve(result));
      return result.response.status === 202;
    },
    onSuccess: refresh,
    onError,
  });
  const data = connected ? destinations.data : undefined;
  return (
    <Pane title="Aitum Multistream" label="Aitum Multistream" hint={data?.version ?? undefined}>
      {!connected ? (
        <p className="text-sm text-muted-foreground">
          <Trans>Connect OBS to see destinations.</Trans>
        </p>
      ) : destinations.isError ? (
        <p className="text-sm text-muted-foreground">{errorMessage(destinations.error)}</p>
      ) : !data ? (
        <p className="text-sm text-muted-foreground">
          <Trans>Looking for Aitum Multistream…</Trans>
        </p>
      ) : !data.version ? (
        <p className="text-sm text-muted-foreground">
          <Trans>Aitum Multistream 1.0.9 or newer is required on this OBS.</Trans>
        </p>
      ) : data.outputs.length === 0 ? (
        <p className="text-sm text-muted-foreground">
          <Trans>No destinations configured in Aitum Multistream.</Trans>
        </p>
      ) : (
        <>
          <p id={id} className="mb-2 text-xs text-muted-foreground">
            <Trans>
              Turn on to start a destination with the main stream. When the main stream stops, all
              active destinations stop.
            </Trans>
          </p>
          <ul className="divide-y">
            {data.outputs.map((output, index) => {
              const ambiguous =
                data.outputs.filter(
                  (other) => other.name.toLowerCase() === output.name.toLowerCase(),
                ).length !== 1;
              const nameId = `${id}-name-${index}`;
              const followId = `${id}-follow-${index}`;
              const switchId = `${id}-switch-${index}`;
              return (
                <li
                  className="flex flex-wrap items-center gap-3 py-2"
                  key={JSON.stringify([output.name, output.vertical, index])}
                >
                  <div className="min-w-0 grow">
                    <div id={nameId} className="break-words text-sm font-medium">
                      {output.name}
                    </div>
                    <div className="text-xs text-muted-foreground">
                      {ambiguous ? (
                        <Trans>Give this destination a unique name in Aitum.</Trans>
                      ) : (
                        <OutputState output={output} />
                      )}
                      {stream.data &&
                        stream.variables?.name === output.name &&
                        streaming &&
                        output.active !== true && (
                          <div role="status">
                            <Trans>
                              Waiting for Aitum to start. Check for a confirmation in OBS. To skip
                              it, turn off “Show confirmation dialog when starting streams” in OBS
                              settings.
                            </Trans>
                          </div>
                        )}
                    </div>
                  </div>
                  <label className="inline-flex items-center gap-2 text-xs" htmlFor={switchId}>
                    <span id={followId}>
                      <Trans>Follow main stream</Trans>
                    </span>
                    <Switch
                      id={switchId}
                      aria-labelledby={`${followId} ${nameId}`}
                      aria-describedby={id}
                      checked={output.enabled}
                      disabled={!canManage || ambiguous || toggle.isPending}
                      onCheckedChange={(enabled) => toggle.mutate({ name: output.name, enabled })}
                    />
                  </label>
                  {output.active !== true && (
                    <Button
                      size="sm"
                      variant="outline"
                      aria-label={t`Start ${output.name}`}
                      disabled={
                        !canControl ||
                        !streaming ||
                        !output.enabled ||
                        ambiguous ||
                        stream.isPending
                      }
                      onClick={() => stream.mutate({ name: output.name, active: true })}
                    >
                      <Trans>Start</Trans>
                    </Button>
                  )}
                  {output.active !== false && (
                    <Button
                      size="sm"
                      variant="outline"
                      aria-label={t`Stop ${output.name}`}
                      disabled={!canControl || ambiguous || stream.isPending}
                      onClick={() => stream.mutate({ name: output.name, active: false })}
                    >
                      <Trans>Stop</Trans>
                    </Button>
                  )}
                </li>
              );
            })}
          </ul>
        </>
      )}
    </Pane>
  );
}

export function bitrate(
  previous: Stats | undefined,
  current: Stats | undefined,
): number | undefined {
  if (!previous?.outputActive || !current?.outputActive) return undefined;
  const elapsed = current.outputDuration - previous.outputDuration;
  const bytes = current.outputBytes - previous.outputBytes;
  if (elapsed <= 0 || bytes < 0) return undefined;
  return Math.round((8 * bytes) / elapsed);
}

function OutputState({ output }: { output: Output }) {
  const previous = useRef<Stats | undefined>(undefined);
  const [kbps, setKbps] = useState<number | undefined>();
  const stats = output.stats ?? undefined;
  useEffect(() => {
    setKbps(bitrate(previous.current, stats));
    previous.current = stats;
  }, [stats]);
  if (stats?.outputReconnecting) return <Trans>Reconnecting</Trans>;
  if (output.active === true) {
    return kbps === undefined ? <Trans>Live</Trans> : <Trans>Live · {formatKbps(kbps)} kbps</Trans>;
  }
  return output.active === false ? <Trans>Off</Trans> : <Trans>Status unavailable</Trans>;
}
