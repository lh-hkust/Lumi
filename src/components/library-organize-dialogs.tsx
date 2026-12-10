import { useTranslation } from "react-i18next";
import { LoaderCircleIcon, PencilIcon, Trash2Icon } from "lucide-react";

import { AppButton } from "@/components/app/app-button";
import {
  AppDialog,
  AppDialogContent,
  AppDialogDescription,
  AppDialogFooter,
  AppDialogHeader,
  AppDialogTitle,
} from "@/components/app/app-dialog";
import { AppInput } from "@/components/app/app-input";
import {
  ORGANIZE_NAME_MAX_CHARS,
  organizeErrorKey,
  type LibraryGroupDto,
  type LibraryTagDto,
} from "@/lib/library-organize";
import {
  draftIsSubmittable,
  type LibraryOrganizeState,
  type MembershipState,
  type OrganizeKind,
} from "@/lib/library-organize-state";

/**
 * The library organize membership dialogs (T U.17a / FR-LB-10 + FR-LB-11,
 * J8 steps 4a/4b): the tag editor, the group editor, and the tag
 * manager. The name prompt and the delete confirmation live beside them
 * (`library-organize-prompts`). State lives in the parent
 * (`LibraryBrowser`'s organize reducer); these components are
 * presentation — state in, intents out (the `EditScheduleDialog` /
 * `VerifyDialog` pattern).
 *
 * - The membership editors toggle in place: a tag / group the whole
 *   selection carries reads pressed (a click removes it), one nobody
 *   carries reads unpressed (a click adds it), and a mixed one reads
 *   `aria-pressed="mixed"` — its click always goes the additive way
 *   first (never a destructive surprise); a second click then removes.
 * - Every refusal renders inline under the control that caused it, with
 *   the copy of the engine's stable code: the backend is the authority,
 *   and the UI never pre-decides a duplicate name or a stale entry.
 */

/** The locale keys of one dimension's membership dialog. */
const DIALOG_KEYS = {
  tag: {
    newPlaceholder: "library.organize.tag_dialog.new_placeholder",
    newSubmit: "library.organize.tag_dialog.new_submit",
  },
  group: {
    newPlaceholder: "library.organize.group_dialog.new_placeholder",
    newSubmit: "library.organize.group_dialog.new_submit",
  },
} as const;

/** The organize refusal's copy: the stable code's sentence, with the
 * kind and the length limit the name rules interpolate. Exported for
 * the prompts beside this file. */
export function OrganizeErrorLine({ code, kind }: { code: string; kind: OrganizeKind }) {
  const { t } = useTranslation();
  return (
    <p className="text-destructive text-sm" role="alert" data-organize-error={code}>
      {t(organizeErrorKey(code), {
        kind: t(kind === "tag" ? "library.organize.tag_noun" : "library.organize.group_noun"),
        max: ORGANIZE_NAME_MAX_CHARS,
      })}
    </p>
  );
}

/** The new-tag / new-group line of a membership dialog: the name input
 * and the create-and-apply submit. A blank draft has nothing to submit,
 * so the button waits; every other rule is the engine's. */
function NewItemForm({
  kind,
  draft,
  busy,
  onChange,
  onSubmit,
}: {
  kind: OrganizeKind;
  draft: string;
  busy: boolean;
  onChange: (value: string) => void;
  onSubmit: () => void;
}) {
  const { t } = useTranslation();
  const keys = DIALOG_KEYS[kind];
  const submittable = draftIsSubmittable(draft) && !busy;
  return (
    <form
      className="flex items-center gap-2"
      data-organize-new-form={kind}
      onSubmit={(event) => {
        event.preventDefault();
        if (submittable) onSubmit();
      }}
    >
      <AppInput
        value={draft}
        onChange={(event) => onChange(event.target.value)}
        placeholder={t(keys.newPlaceholder)}
        aria-label={t(keys.newPlaceholder)}
        disabled={busy}
        maxLength={ORGANIZE_NAME_MAX_CHARS + 16}
        className="h-8 flex-1"
        data-organize-new-input={kind}
      />
      <AppButton
        type="submit"
        variant="outline"
        size="sm"
        disabled={!submittable}
        data-organize-new-submit={kind}
      >
        {busy ? <LoaderCircleIcon className="size-3.5 animate-spin" aria-hidden="true" /> : null}
        {t(keys.newSubmit)}
      </AppButton>
    </form>
  );
}

/** One tag / group choice of a membership dialog: pressed, mixed, or
 * unpressed, with the live count. */
function MembershipChip({
  label,
  count,
  state,
  busy,
  onToggle,
  hook,
}: {
  label: string;
  count: number;
  state: MembershipState;
  busy: boolean;
  onToggle: () => void;
  /** The `data-organize-option` value: the tag name / the group id. */
  hook: string;
}) {
  const { t } = useTranslation();
  const pressed = state === "all";
  return (
    <AppButton
      size="sm"
      variant={pressed ? "secondary" : "outline"}
      aria-pressed={state === "some" ? "mixed" : pressed}
      disabled={busy}
      onClick={onToggle}
      title={
        state === "some" ? t("library.organize.membership_mixed") : t("library.organize.tags_title")
      }
      data-organize-option={hook}
      data-organize-option-state={state}
      className="h-7 max-w-48 gap-1 px-2 text-xs"
    >
      <span className="truncate">{label}</span>
      <span className="text-muted-foreground">{count}</span>
      {state === "some" ? (
        <span
          className="bg-muted text-muted-foreground rounded px-1 text-[0.625rem]"
          data-organize-option-mixed="true"
        >
          {t("library.organize.membership_mixed")}
        </span>
      ) : null}
    </AppButton>
  );
}

// ---------------------------------------------------------------------------
// The tag membership editor (J8 step 4a)
// ---------------------------------------------------------------------------

export interface OrganizeTagDialogProps {
  /** The organize state (the parent's reducer). */
  state: LibraryOrganizeState;
  /** Every tag with its live count. */
  tags: LibraryTagDto[];
  /** How much of the selection carries one tag. */
  membershipOf: (tagName: string) => MembershipState;
  /** A tag chip clicked (add it to / remove it from the selection). */
  onToggle: (tag: LibraryTagDto) => void;
  /** The new-tag input changed. */
  onNewDraft: (value: string) => void;
  /** The new tag's submit (create it and apply it to the selection). */
  onSubmitNew: () => void;
  /** The dialog's close. */
  onClose: () => void;
}

export function OrganizeTagDialog({
  state,
  tags,
  membershipOf,
  onToggle,
  onNewDraft,
  onSubmitNew,
  onClose,
}: OrganizeTagDialogProps) {
  const { t } = useTranslation();
  return (
    <AppDialog open onOpenChange={(open) => (!open && !state.busy ? onClose() : undefined)}>
      <AppDialogContent className="max-w-md" data-organize-dialog="tag">
        <AppDialogHeader>
          <AppDialogTitle>{t("library.organize.tag_dialog.title")}</AppDialogTitle>
          <AppDialogDescription>
            {t("library.organize.tag_dialog.description", { count: state.selected.length })}
          </AppDialogDescription>
        </AppDialogHeader>
        {tags.length === 0 ? (
          <p className="text-muted-foreground text-sm" data-organize-options-empty="true">
            {t("library.organize.tag_dialog.empty")}
          </p>
        ) : null}
        <div
          className="flex max-h-48 flex-wrap gap-1.5 overflow-y-auto"
          data-organize-options="tag"
        >
          {tags.map((tag) => (
            <MembershipChip
              key={tag.id}
              label={tag.name}
              count={tag.entry_count}
              state={membershipOf(tag.name)}
              busy={state.busy}
              onToggle={() => onToggle(tag)}
              hook={tag.name}
            />
          ))}
        </div>
        <NewItemForm
          kind="tag"
          draft={state.newDraft}
          busy={state.busy}
          onChange={onNewDraft}
          onSubmit={onSubmitNew}
        />
        {state.errorCode ? <OrganizeErrorLine code={state.errorCode} kind="tag" /> : null}
        <AppDialogFooter>
          <AppButton
            variant="secondary"
            onClick={onClose}
            disabled={state.busy}
            data-organize-close="true"
          >
            {t("actions.close")}
          </AppButton>
        </AppDialogFooter>
      </AppDialogContent>
    </AppDialog>
  );
}

// ---------------------------------------------------------------------------
// The group membership editor (J8 step 4b)
// ---------------------------------------------------------------------------

export interface OrganizeGroupDialogProps {
  /** The organize state (the parent's reducer). */
  state: LibraryOrganizeState;
  /** Every group with its live member count. */
  groups: LibraryGroupDto[];
  /** How much of the selection belongs to one group. */
  membershipOf: (groupId: number) => MembershipState;
  /** A group chip clicked (add the selection to / remove it from the group). */
  onToggle: (group: LibraryGroupDto) => void;
  /** The new-group input changed. */
  onNewDraft: (value: string) => void;
  /** The new group's submit (create it and add the selection). */
  onSubmitNew: () => void;
  /** The dialog's close. */
  onClose: () => void;
}

export function OrganizeGroupDialog({
  state,
  groups,
  membershipOf,
  onToggle,
  onNewDraft,
  onSubmitNew,
  onClose,
}: OrganizeGroupDialogProps) {
  const { t } = useTranslation();
  return (
    <AppDialog open onOpenChange={(open) => (!open && !state.busy ? onClose() : undefined)}>
      <AppDialogContent className="max-w-md" data-organize-dialog="group">
        <AppDialogHeader>
          <AppDialogTitle>{t("library.organize.group_dialog.title")}</AppDialogTitle>
          <AppDialogDescription>
            {t("library.organize.group_dialog.description", { count: state.selected.length })}
          </AppDialogDescription>
        </AppDialogHeader>
        {groups.length === 0 ? (
          <p className="text-muted-foreground text-sm" data-organize-options-empty="true">
            {t("library.organize.group_dialog.empty")}
          </p>
        ) : null}
        <div
          className="flex max-h-48 flex-wrap gap-1.5 overflow-y-auto"
          data-organize-options="group"
        >
          {groups.map((group) => (
            <MembershipChip
              key={group.id}
              label={group.name}
              count={group.entry_count}
              state={membershipOf(group.id)}
              busy={state.busy}
              onToggle={() => onToggle(group)}
              hook={String(group.id)}
            />
          ))}
        </div>
        <NewItemForm
          kind="group"
          draft={state.newDraft}
          busy={state.busy}
          onChange={onNewDraft}
          onSubmit={onSubmitNew}
        />
        {state.errorCode ? <OrganizeErrorLine code={state.errorCode} kind="group" /> : null}
        <AppDialogFooter>
          <AppButton
            variant="secondary"
            onClick={onClose}
            disabled={state.busy}
            data-organize-close="true"
          >
            {t("actions.close")}
          </AppButton>
        </AppDialogFooter>
      </AppDialogContent>
    </AppDialog>
  );
}

// ---------------------------------------------------------------------------
// The tag manager (rename / delete the library's tags)
// ---------------------------------------------------------------------------

/** The tag list with per-row rename and delete entries. A row's delete
 * entry only opens the IA-05 confirmation (`library-organize-prompts`). */
export function OrganizeManageTagsDialog({
  tags,
  onRename,
  onDelete,
  onClose,
}: {
  tags: LibraryTagDto[];
  onRename: (tag: LibraryTagDto) => void;
  onDelete: (tag: LibraryTagDto) => void;
  onClose: () => void;
}) {
  const { t } = useTranslation();
  return (
    <AppDialog open onOpenChange={(open) => (!open ? onClose() : undefined)}>
      <AppDialogContent className="max-w-md" data-organize-dialog="manage-tags">
        <AppDialogHeader>
          <AppDialogTitle>{t("library.organize.manage_tags.title")}</AppDialogTitle>
        </AppDialogHeader>
        {tags.length === 0 ? (
          <p className="text-muted-foreground text-sm" data-organize-manage-empty="true">
            {t("library.organize.manage_tags.empty")}
          </p>
        ) : (
          <ul className="flex max-h-72 flex-col gap-1 overflow-y-auto" data-organize-manage-list>
            {tags.map((tag) => (
              <li
                key={tag.id}
                className="flex items-center gap-2 rounded-md border px-2 py-1"
                data-organize-manage-row={tag.name}
              >
                <span className="min-w-0 flex-1 truncate text-sm">{tag.name}</span>
                <span className="text-muted-foreground text-xs">{tag.entry_count}</span>
                <AppButton
                  variant="ghost"
                  size="icon"
                  className="text-muted-foreground size-7"
                  aria-label={t("library.organize.tag_rename", { name: tag.name })}
                  title={t("library.organize.tag_rename", { name: tag.name })}
                  onClick={() => onRename(tag)}
                  data-organize-rename-tag={tag.name}
                >
                  <PencilIcon className="size-3.5" aria-hidden="true" />
                </AppButton>
                <AppButton
                  variant="ghost"
                  size="icon"
                  className="text-muted-foreground hover:text-destructive size-7"
                  aria-label={t("library.organize.tag_delete", { name: tag.name })}
                  title={t("library.organize.tag_delete", { name: tag.name })}
                  onClick={() => onDelete(tag)}
                  data-organize-delete-tag={tag.name}
                >
                  <Trash2Icon className="size-3.5" aria-hidden="true" />
                </AppButton>
              </li>
            ))}
          </ul>
        )}
        <AppDialogFooter>
          <AppButton variant="secondary" onClick={onClose}>
            {t("actions.close")}
          </AppButton>
        </AppDialogFooter>
      </AppDialogContent>
    </AppDialog>
  );
}
