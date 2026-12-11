import { useTranslation } from "react-i18next";
import { FolderPlusIcon, TagsIcon, Trash2Icon } from "lucide-react";

import { AppButton } from "@/components/app/app-button";

/**
 * The organize mode's floating bar (T U.17a, J8 step 3): the bottom bar
 * of the browse while the multi-select mode is on. It answers the three
 * questions of the mode: what is selected (the counter), how to select
 * everything the filters match (select all), and what can be done with
 * it (tag / add to group — and, T 4.8, remove the selected works from
 * the library, which opens the IA-05 confirmation rather than acting).
 *
 * With nothing selected the counter reads as the mode's hint (click
 * cards to select works) and the two organize actions wait — there is
 * nothing to apply them to. The bar floats over the grid's bottom edge;
 * the scroller keeps a matching spacer so the last row stays reachable.
 *
 * Presentation only: the counts come in as props, the intents go out.
 */
export interface LibraryOrganizeBarProps {
  /** How many entries are selected. */
  selectedCount: number;
  /** How many entries match the current filters (the select-all size). */
  matchCount: number;
  /** A mutation is in flight. */
  busy: boolean;
  /** Select every match clicked. */
  onSelectAll: () => void;
  /** Clear the selection clicked. */
  onClear: () => void;
  /** The tag editor opened for the selection. */
  onTag: () => void;
  /** The group editor opened for the selection. */
  onGroup: () => void;
  /** The removal confirmation opened for the selection (T 4.8). */
  onRemove: () => void;
}

export function LibraryOrganizeBar({
  selectedCount,
  matchCount,
  busy,
  onSelectAll,
  onClear,
  onTag,
  onGroup,
  onRemove,
}: LibraryOrganizeBarProps) {
  const { t } = useTranslation();
  const none = selectedCount === 0;
  return (
    <div
      className="pointer-events-none absolute inset-x-0 bottom-0 z-10 flex justify-center p-2"
      data-organize-bar="true"
      data-organize-selected-count={selectedCount}
    >
      <div className="bg-card text-card-foreground shadow-elevation-2 pointer-events-auto flex flex-wrap items-center gap-x-2 gap-y-1 rounded-lg border px-3 py-2">
        <span
          className="text-muted-foreground text-sm whitespace-nowrap"
          data-organize-selected="true"
        >
          {none
            ? t("library.organize.bar_hint")
            : t("library.organize.selected", { count: selectedCount })}
        </span>
        <AppButton
          variant="ghost"
          size="sm"
          className="text-xs"
          disabled={busy || matchCount === 0}
          onClick={onSelectAll}
          data-organize-select-all="true"
        >
          {t("library.organize.select_all", { count: matchCount })}
        </AppButton>
        <AppButton
          variant="ghost"
          size="sm"
          className="text-xs"
          disabled={busy || none}
          onClick={onClear}
          data-organize-clear="true"
        >
          {t("library.organize.clear_selection")}
        </AppButton>
        <AppButton size="sm" disabled={busy || none} onClick={onTag} data-organize-tag="true">
          <TagsIcon className="size-3.5" aria-hidden="true" />
          {t("library.organize.bar_tag")}
        </AppButton>
        <AppButton size="sm" disabled={busy || none} onClick={onGroup} data-organize-group="true">
          <FolderPlusIcon className="size-3.5" aria-hidden="true" />
          {t("library.organize.bar_group")}
        </AppButton>
        {/* The destructive action stays a quiet entry (the T U.7
            demotion): the IA-05 confirmation carries the danger weight. */}
        <AppButton
          variant="ghost"
          size="sm"
          className="text-muted-foreground"
          disabled={busy || none}
          onClick={onRemove}
          data-organize-remove="true"
        >
          <Trash2Icon className="size-3.5" aria-hidden="true" />
          {t("library.organize.bar_remove")}
        </AppButton>
      </div>
    </div>
  );
}
