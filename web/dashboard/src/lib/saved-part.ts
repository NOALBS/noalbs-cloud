import type { Switcher } from "@/api/types";

type Part = "triggers" | "behaviour" | "scenes";

/** An API still on the previous release, mid-rollout, answers with the whole switcher. */
export function savedPart<K extends Part>(response: Switcher[K], part: K): Switcher[K] {
  return part in response ? (response as unknown as Pick<Switcher, K>)[part] : response;
}
