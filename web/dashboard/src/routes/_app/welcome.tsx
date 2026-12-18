import { t } from "@lingui/core/macro";
import { Trans } from "@lingui/react/macro";
import { useMutation, useQuery, useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { createFileRoute, Link, useNavigate } from "@tanstack/react-router";
import { ArrowLeft, Check, Link2, Loader2, Plus, X } from "lucide-react";
import { type SubmitEvent, useState } from "react";
import { api, unwrap } from "@/api/client";
import { meQuery, queryKeys, slugAvailableQuery, workspacesQuery } from "@/api/queries";
import { MinimalHeader } from "@/components/minimal-header";
import { NoticeBanners } from "@/components/notice-banner";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { useDebouncedValue } from "@/hooks/use-debounced-value";
import { translateApiMessage } from "@/lib/api-messages";
import { errorMessage } from "@/lib/errors";
import { inviteTokenFrom, SLUG_MIN_LENGTH, slugInput, slugify } from "@/lib/slug";
import { cn } from "@/lib/utils";

interface WelcomeSearch {
  mode?: "create" | "join";
}

export const Route = createFileRoute("/_app/welcome")({
  validateSearch: (search: Record<string, unknown>): WelcomeSearch => ({
    mode: search.mode === "create" || search.mode === "join" ? search.mode : undefined,
  }),
  loader: ({ context }) => context.queryClient.query({ ...workspacesQuery, staleTime: "static" }),
  component: WelcomePage,
});

function WelcomePage() {
  const { mode } = Route.useSearch();
  const { data: me } = useSuspenseQuery(meQuery);
  const { data: workspaces } = useSuspenseQuery(workspacesQuery);
  const username = me.connections[0]?.username;
  const firstRun = workspaces.length === 0;

  return (
    <div className="flex min-h-dvh flex-col">
      <MinimalHeader me={me} />
      <NoticeBanners />
      <main className="flex flex-1 flex-col items-center gap-10 px-4 pt-12 pb-16 md:pt-20">
        <div className="flex max-w-xl flex-col items-center gap-2.5 text-center">
          <h1 className="text-3xl font-bold tracking-tight md:text-4xl">
            {firstRun ? (username ? t`Welcome, ${username}` : t`Welcome`) : t`Add a workspace`}
          </h1>
          <p className="text-muted-foreground">
            <Trans>
              Create a workspace for your stream, or join the one your team already uses.
            </Trans>
          </p>
        </div>

        <div className="grid w-full max-w-220 gap-5 md:grid-cols-2">
          <CreateWorkspace autoFocus={mode !== "join"} />
          <JoinWorkspace autoFocus={mode === "join"} />
        </div>

        {!firstRun && workspaces[0] && (
          <Link
            to="/$workspace"
            params={{ workspace: me.last_workspace_slug ?? workspaces[0].url_slug }}
            className="flex items-center gap-2 text-sm font-medium text-primary hover:underline"
          >
            <ArrowLeft className="size-4 rtl:-scale-x-100" />
            <Trans>Back to my workspace</Trans>
          </Link>
        )}
      </main>
    </div>
  );
}

function CreateWorkspace({ autoFocus }: { autoFocus: boolean }) {
  const [name, setName] = useState("");
  const [customSlug, setCustomSlug] = useState<string | null>(null);
  const slug = customSlug ?? slugify(name);
  const debouncedSlug = useDebouncedValue(slug);
  const queryClient = useQueryClient();
  const navigate = useNavigate();

  const availability = useQuery({
    ...slugAvailableQuery(debouncedSlug),
    enabled: debouncedSlug.length >= SLUG_MIN_LENGTH,
  });
  const checking = slug !== debouncedSlug || availability.isFetching;
  const unavailable = !checking && availability.data?.available === false;

  const create = useMutation({
    mutationFn: () => unwrap(api.POST("/workspaces", { body: { name, url_slug: slug } })),
    onSuccess: async (workspace) => {
      await queryClient.invalidateQueries({ queryKey: queryKeys.workspaces });
      await queryClient.invalidateQueries({ queryKey: queryKeys.me });
      await navigate({ to: "/$workspace", params: { workspace: workspace.url_slug } });
    },
  });

  const submit = (event: SubmitEvent) => {
    event.preventDefault();
    create.mutate();
  };

  return (
    <form onSubmit={submit} className="flex flex-col gap-5 rounded-2xl border bg-card p-6.5">
      <span className="flex size-10 items-center justify-center rounded-xl bg-primary-soft text-primary-soft-foreground">
        <Plus className="size-5" />
      </span>
      <div className="flex flex-col gap-1.5">
        <h2 className="text-xl font-semibold">
          <Trans>Create a workspace</Trans>
        </h2>
        <p className="text-sm leading-relaxed text-muted-foreground">
          <Trans>You’ll be the owner. Add a switcher and invite your mods next.</Trans>
        </p>
      </div>

      <div className="flex flex-col gap-2">
        <Label htmlFor="workspace-name">
          <Trans>Workspace name</Trans>
        </Label>
        <Input
          id="workspace-name"
          value={name}
          onChange={(event) => setName(event.target.value)}
          placeholder={t`Nomad Live`}
          maxLength={60}
          autoFocus={autoFocus}
          className="h-11"
        />
      </div>

      <div className="flex flex-col gap-2">
        <Label htmlFor="workspace-slug">
          <Trans>URL</Trans>
        </Label>
        <div className="flex h-11 items-center rounded-md border border-input bg-transparent ps-3 focus-within:ring-[3px] focus-within:ring-ring/50">
          <span className="font-mono text-sm text-muted-foreground">{window.location.host}/</span>
          <input
            id="workspace-slug"
            value={slug}
            onChange={(event) => setCustomSlug(slugInput(event.target.value))}
            className="h-full min-w-0 flex-1 bg-transparent pe-3 font-mono text-sm outline-none"
            spellCheck={false}
            aria-describedby="slug-status"
          />
        </div>
        <p
          id="slug-status"
          className={cn(
            "flex min-h-5 items-center gap-1.5 text-xs",
            unavailable ? "text-destructive" : "text-muted-foreground",
          )}
        >
          {slug.length < SLUG_MIN_LENGTH ? (
            t`At least 3 characters: letters, numbers and dashes.`
          ) : checking ? (
            <>
              <Loader2 className="size-3.5 animate-spin" /> <Trans>Checking…</Trans>
            </>
          ) : unavailable ? (
            <>
              <X className="size-3.5" /> {translateApiMessage(availability.data?.message ?? "")}
            </>
          ) : availability.data?.available ? (
            <>
              <Check className="size-3.5 text-live" /> <Trans>Available</Trans>
            </>
          ) : null}
        </p>
      </div>

      {create.error && <p className="text-sm text-destructive">{errorMessage(create.error)}</p>}

      <Button
        type="submit"
        size="lg"
        className="mt-auto h-12 rounded-xl"
        disabled={!name.trim() || slug.length < SLUG_MIN_LENGTH || unavailable || create.isPending}
      >
        {create.isPending ? t`Creating…` : t`Create workspace`}
      </Button>
    </form>
  );
}

function JoinWorkspace({ autoFocus }: { autoFocus: boolean }) {
  const [link, setLink] = useState("");
  const [invalid, setInvalid] = useState(false);
  const navigate = useNavigate();

  const submit = (event: SubmitEvent) => {
    event.preventDefault();
    const token = inviteTokenFrom(link);
    if (!token) {
      setInvalid(true);
      return;
    }
    void navigate({ to: "/invite/$token", params: { token } });
  };

  return (
    <form onSubmit={submit} className="flex flex-col gap-5 rounded-2xl border bg-card p-6.5">
      <span className="flex size-10 items-center justify-center rounded-xl bg-live/15 text-live">
        <Link2 className="size-5" />
      </span>
      <div className="flex flex-col gap-1.5">
        <h2 className="text-xl font-semibold">
          <Trans>Join with an invite</Trans>
        </h2>
        <p className="text-sm leading-relaxed text-muted-foreground">
          <Trans>Mod for someone? Paste the link they sent you.</Trans>
        </p>
      </div>

      <div className="flex flex-col gap-2">
        <Label htmlFor="invite-link">
          <Trans>Invite link</Trans>
        </Label>
        <Input
          id="invite-link"
          value={link}
          onChange={(event) => {
            setLink(event.target.value);
            setInvalid(false);
          }}
          placeholder={`${window.location.host}/invite/…`}
          autoFocus={autoFocus}
          aria-invalid={invalid}
          className="h-11 font-mono"
        />
        <p className={cn("text-xs", invalid ? "text-destructive" : "text-muted-foreground")}>
          {invalid
            ? t`That doesn’t look like an invite link.`
            : t`Invites expire, so ask for a new one if it doesn’t work.`}
        </p>
      </div>

      <Button
        type="submit"
        size="lg"
        variant="outline"
        className="mt-auto h-12 rounded-xl"
        disabled={!link.trim()}
      >
        <Trans>Continue</Trans>
      </Button>
    </form>
  );
}
