import { useTranslation } from "react-i18next";
import { PencilIcon, PlusIcon, Trash2Icon } from "lucide-react";

import { AppButton } from "@/components/app/app-button";
import type { LibraryGroupDto } from "@/lib/library-organize";
import { cn } from "@/lib/utils";

/**
 * The groups sidebar (T U.17a / FR-LB-11, the J8 groups view): the
 * library's groups as a second browsing dimension beside the grid.
 *
 * - Browsing a group is one more filter of the same browse query: the
 *   first row is every entry regardless of group, each group row narrows
 *   the grid to its members (the other filters and the search stay
 *   active on top — J8 step 5 keeps the filter context).
 * - Each row carries its live member count and the quiet rename / delete
 *   entries. The delete entry only opens the IA-05 confirmation; the
 *   works and their files are never touched by it (FR-LB-11-A1).
 * - Empty state: no groups yet — the new-group entry is right there.
 *
 * Presentation only: the groups and the active group come in as props,
 * the intents go out as callbacks (`LibraryBrowser` owns the IPC).
 */
export interface LibraryGroupSidebarProps {
  /** Every group with its live member count, in creation order. */
  groups: LibraryGroupDto[];
  /** The group the grid is narrowed to; `null` = every entry. */
  activeGroupId: number | null;
  /** A row clicked: browse that group (`null` = every entry). */
  onSelect: (groupId: number | null) => void;
  /** The new-group entry clicked. */
  onCreate: () => void;
  /** A row's rename entry clicked. */
  onRename: (group: LibraryGroupDto) => void;
  /** A row's delete entry clicked (opens the confirmation). */
  onDelete: (group: LibraryGroupDto) => void;
}

export function LibraryGroupSidebar({
  groups,
  activeGroupId,
  onSelect,
  onCreate,
  onRename,
  onDelete,
}: LibraryGroupSidebarProps) {
  const { t } = useTranslation();
  return (
    <aside
      className="flex w-40 shrink-0 flex-col gap-1"
      aria-label={t("library.organize.groups_title")}
      data-organize-sidebar="true"
    >
      <div className="flex items-center justify-between gap-1 px-1">
        <span className="text-muted-foreground text-xs font-semibold">
          {t("library.organize.groups_title")}
        </span>
        <AppButton
          variant="ghost"
          size="icon"
          className="size-7"
          aria-label={t("library.organize.groups_create")}
          title={t("library.organize.groups_create")}
          onClick={onCreate}
          data-organize-create-group="true"
        >
          <PlusIcon className="size-4" aria-hidden="true" />
        </AppButton>
      </div>
      <AppButton
        variant={activeGroupId === null ? "secondary" : "ghost"}
        size="sm"
        className="h-auto w-full justify-start px-2 py-1 font-normal"
        aria-current={activeGroupId === null ? "true" : undefined}
        onClick={() => onSelect(null)}
        data-organize-group="all"
      >
        {t("library.organize.group_all")}
      </AppButton>
      {groups.length === 0 ? (
        <p className="text-muted-foreground px-2 py-1 text-xs" data-organize-groups-empty="true">
          {t("library.organize.groups_empty")}
        </p>
      ) : null}
      <ul className="flex min-h-0 flex-col gap-0.5 overflow-y-auto">
        {groups.map((group) => {
          const active = group.id === activeGroupId;
          return (
            <li
              key={group.id}
              className={cn("flex items-center gap-0.5 rounded-md", active && "bg-accent")}
              data-organize-group-row={group.id}
            >
              <AppButton
                variant="ghost"
                size="sm"
                className={cn(
                  "h-auto min-w-0 flex-1 flex-col items-start gap-0 px-2 py-1 font-normal",
                )}
                aria-current={active ? "true" : undefined}
                onClick={() => onSelect(group.id)}
                data-organize-group={group.id}
                data-organize-group-name={group.name}
              >
                <span className="block w-full truncate text-left text-sm">{group.name}</span>
                <span className="text-muted-foreground block w-full truncate text-left text-xs">
                  {t("library.organize.group_count", { count: group.entry_count })}
                </span>
              </AppButton>
              <AppButton
                variant="ghost"
                size="icon"
                className="text-muted-foreground size-7 shrink-0"
                aria-label={t("library.organize.group_rename", { name: group.name })}
                title={t("library.organize.group_rename")}
                onClick={() => onRename(group)}
                data-organize-rename-group={group.id}
              >
                <PencilIcon className="size-3.5" aria-hidden="true" />
              </AppButton>
              <AppButton
                variant="ghost"
                size="icon"
                className="text-muted-foreground hover:text-destructive size-7 shrink-0"
                aria-label={t("library.organize.group_delete", { name: group.name })}
                title={t("library.organize.group_delete")}
                onClick={() => onDelete(group)}
                data-organize-delete-group={group.id}
              >
                <Trash2Icon className="size-3.5" aria-hidden="true" />
              </AppButton>
            </li>
          );
        })}
      </ul>
    </aside>
  );
}
