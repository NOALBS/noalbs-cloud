import { Trans } from "@lingui/react/macro";

export function AddFeedOption({
  checked,
  onChange,
}: {
  checked: boolean;
  onChange: (checked: boolean) => void;
}) {
  return (
    <label className="flex items-center gap-2 text-sm">
      <input
        type="checkbox"
        checked={checked}
        onChange={(event) => onChange(event.target.checked)}
      />
      <Trans>Add a feed after creating the server</Trans>
    </label>
  );
}
