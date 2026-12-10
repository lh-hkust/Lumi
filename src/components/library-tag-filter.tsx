import { useTranslation } from "react-i18next";
import { PencilIcon } from "lucide-react";

import { AppButton } from "@/components/app/app-button";
import type { LibraryTagDto } from "@/lib/library-organize";
import type { TagMatch } from "@/lib/library-browse-state";

/**
 * The tag filter row (T U.17a / FR-LB-10, the J8 tag view): every tag
 * as a toggle chip under the browse toolbar.
 *
 * - A chip toggles its tag into the filter; several tags combine per the
 *   match switch ("any" = the union, "all" = the intersection —
 *   FR-LB-10's union / intersection). The switch shows only once two or
 *   more tags are
 *   active, the only case where it means anything.
 * - The chip's count is the tag's live entry count; the grid's own
 *   counter is the filtered total.
 * - Empty state: no tags yet — one line says how the first one gets made
 *   (the organize mode), instead of an empty control.
 * - The pencil opens the tag manager (rename / delete).
 *
 * Presentation only: the tags and the active tag names come in as props,
 * the intents go out as callbacks.
 */
export interface LibraryTagFilterProps {
  /** Every tag with its live entry count. */
  tags: LibraryTagDto[];
  /** The tag names currently filtering the grid (sorted). */
  selected: readonly string[];
  /** How several active tags combine. */
  tagMatch: TagMatch;
  /** A chip clicked: add the tag to / remove it from the filter. */
  onToggleTag: (name: string) => void;
  /** The match switch changed. */
  onTagMatch: (match: TagMatch) => void;
  /** The tag manager's entry clicked. */
  onManage: () => void;
}

export function LibraryTagFilter({
  tags,
  selected,
  tagMatch,
  onToggleTag,
  onTagMatch,
  onManage,
}: LibraryTagFilterProps) {
  const { t } = useTranslation();
  return (
    <div
      className="flex flex-wrap items-center gap-1.5"
      role="group"
      aria-label={t("library.organize.tags_title")}
      data-tag-filter="true"
    >
      <span className="text-muted-foreground text-xs font-medium">
        {t("library.organize.tags_title")}
      </span>
      {tags.length === 0 ? (
        <span className="text-muted-foreground text-xs" data-tag-filter-empty="true">
          {t("library.organize.tags_empty")}
        </span>
      ) : null}
      <div className="flex flex-wrap items-center gap-1" data-tag-chips="true">
        {tags.map((tag) => {
          const active = selected.includes(tag.name);
          return (
            <AppButton
              key={tag.id}
              size="sm"
              variant={active ? "secondary" : "ghost"}
              className="h-7 gap-1 px-2 text-xs font-normal"
              aria-pressed={active}
              onClick={() => onToggleTag(tag.name)}
              data-tag-chip={tag.name}
              data-tag-active={active ? "true" : "false"}
            >
              {tag.name}
              <span className="text-muted-foreground">{tag.entry_count}</span>
            </AppButton>
          );
        })}
      </div>
      {selected.length >= 2 ? (
        <span
          className="flex items-center gap-0.5"
          role="group"
          aria-label={t("library.organize.tags_match_label")}
          data-tag-match="true"
        >
          <span className="text-muted-foreground ml-1 text-xs">
            {t("library.organize.tags_match_label")}
          </span>
          <AppButton
            size="sm"
            variant={tagMatch === "any" ? "secondary" : "ghost"}
            className="h-7 px-2 text-xs font-normal"
            aria-pressed={tagMatch === "any"}
            onClick={() => onTagMatch("any")}
            data-tag-match-any="true"
          >
            {t("library.organize.tags_match_any")}
          </AppButton>
          <AppButton
            size="sm"
            variant={tagMatch === "all" ? "secondary" : "ghost"}
            className="h-7 px-2 text-xs font-normal"
            aria-pressed={tagMatch === "all"}
            onClick={() => onTagMatch("all")}
            data-tag-match-all="true"
          >
            {t("library.organize.tags_match_all")}
          </AppButton>
        </span>
      ) : null}
      {tags.length > 0 ? (
        <AppButton
          variant="ghost"
          size="icon"
          className="text-muted-foreground ml-auto size-7"
          aria-label={t("library.organize.tags_manage")}
          title={t("library.organize.tags_manage")}
          onClick={onManage}
          data-tags-manage="true"
        >
          <PencilIcon className="size-3.5" aria-hidden="true" />
        </AppButton>
      ) : null}
    </div>
  );
}
