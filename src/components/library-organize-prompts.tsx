import { useTranslation } from "react-i18next";
import { LoaderCircleIcon } from "lucide-react";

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
import { draftIsSubmittable, type LibraryOrganizeState } from "@/lib/library-organize-state";
import { OrganizeErrorLine } from "@/components/library-organize-dialogs";

/**
 * The library organize prompts (T U.17a): the name prompt (rename a tag
 * or a group, create a group) and the IA-05 delete confirmation for a
 * tag or a group. State lives in the parent (`LibraryBrowser`'s organize
 * reducer); both are presentation — state in, intents out.
 *
 * The delete confirmation follows IA-05: it is a second, explicit step,
 * and its copy names the affected scope (the live member count) and
 * states exactly what is kept — the works and their files (FR-LB-11-A1:
 * deleting a group never deletes a work).
 */

/** The prompt's title: which name is being asked for. */
function namePromptTitle(
  dialog: NamePrompt,
):
  | "library.organize.name_dialog.create_group_title"
  | "library.organize.name_dialog.tag_title"
  | "library.organize.name_dialog.group_title" {
  if (dialog.type === "create-group") {
    return "library.organize.name_dialog.create_group_title";
  }
  return dialog.kind === "tag"
    ? "library.organize.name_dialog.tag_title"
    : "library.organize.name_dialog.group_title";
}

/** The rename / create-group prompt showing. */
type NamePrompt =
  { type: "create-group" } | { type: "rename"; kind: "tag" | "group"; id: number; name: string };

/** The kind a refusal's copy names: a create-group prompt is a group. */
function promptKind(dialog: NamePrompt): "tag" | "group" {
  return dialog.type === "create-group" ? "group" : dialog.kind;
}

export interface OrganizeNameDialogProps {
  /** The prompt showing (a rename, or the new-group prompt). */
  dialog: NamePrompt;
  /** The organize state (the parent's reducer). */
  state: LibraryOrganizeState;
  /** The name input changed. */
  onDraft: (value: string) => void;
  /** The prompt's submit. */
  onSubmit: () => void;
  /** The prompt's cancel / X / overlay close. */
  onClose: () => void;
}

export function OrganizeNameDialog({
  dialog,
  state,
  onDraft,
  onSubmit,
  onClose,
}: OrganizeNameDialogProps) {
  const { t } = useTranslation();
  const submittable = draftIsSubmittable(state.draft) && !state.busy;
  return (
    <AppDialog open onOpenChange={(open) => (!open && !state.busy ? onClose() : undefined)}>
      <AppDialogContent className="max-w-sm" data-organize-dialog={dialog.type}>
        <AppDialogHeader>
          <AppDialogTitle>{t(namePromptTitle(dialog))}</AppDialogTitle>
        </AppDialogHeader>
        <form
          className="flex flex-col gap-2"
          data-organize-name-form={dialog.type}
          onSubmit={(event) => {
            event.preventDefault();
            if (submittable) onSubmit();
          }}
        >
          <label className="flex flex-col gap-1.5 text-sm">
            <span>{t("library.organize.name_dialog.label")}</span>
            <AppInput
              value={state.draft}
              onChange={(event) => onDraft(event.target.value)}
              placeholder={t("library.organize.name_dialog.placeholder")}
              autoComplete="off"
              data-organize-name-input="true"
            />
          </label>
          {state.errorCode ? (
            <OrganizeErrorLine code={state.errorCode} kind={promptKind(dialog)} />
          ) : null}
          <AppDialogFooter>
            <AppButton
              type="button"
              variant="secondary"
              onClick={onClose}
              disabled={state.busy}
              data-organize-name-cancel="true"
            >
              {t("actions.cancel")}
            </AppButton>
            <AppButton type="submit" disabled={!submittable} data-organize-name-submit="true">
              {state.busy ? (
                <LoaderCircleIcon className="size-4 animate-spin" aria-hidden="true" />
              ) : null}
              {t("library.organize.name_dialog.submit")}
            </AppButton>
          </AppDialogFooter>
        </form>
      </AppDialogContent>
    </AppDialog>
  );
}

/** The delete confirmation showing: which dimension, and the live count
 * the affected-scope copy names. */
type DeletePrompt = {
  type: "delete";
  kind: "tag" | "group";
  id: number;
  name: string;
  count: number;
};

/** The confirmation's title and description keys. */
function deleteCopy(dialog: DeletePrompt): {
  title: "library.organize.delete_dialog.tag_title" | "library.organize.delete_dialog.group_title";
  description:
    | "library.organize.delete_dialog.tag_description"
    | "library.organize.delete_dialog.tag_description_zero"
    | "library.organize.delete_dialog.group_description"
    | "library.organize.delete_dialog.group_description_zero";
} {
  if (dialog.kind === "tag") {
    return {
      title: "library.organize.delete_dialog.tag_title",
      description:
        dialog.count === 0
          ? "library.organize.delete_dialog.tag_description_zero"
          : "library.organize.delete_dialog.tag_description",
    };
  }
  return {
    title: "library.organize.delete_dialog.group_title",
    description:
      dialog.count === 0
        ? "library.organize.delete_dialog.group_description_zero"
        : "library.organize.delete_dialog.group_description",
  };
}

export interface OrganizeDeleteDialogProps {
  /** The confirmation showing. */
  dialog: DeletePrompt;
  /** The organize state (the parent's reducer). */
  state: LibraryOrganizeState;
  /** The destructive confirm — the only path to the delete command. */
  onConfirm: () => void;
  /** The cancel / X / overlay close. */
  onClose: () => void;
}

export function OrganizeDeleteDialog({
  dialog,
  state,
  onConfirm,
  onClose,
}: OrganizeDeleteDialogProps) {
  const { t } = useTranslation();
  const copy = deleteCopy(dialog);
  return (
    <AppDialog open onOpenChange={(open) => (!open && !state.busy ? onClose() : undefined)}>
      <AppDialogContent
        className="max-w-sm"
        data-organize-dialog="delete"
        data-organize-delete-kind={dialog.kind}
        data-organize-delete-name={dialog.name}
        data-organize-delete-count={dialog.count}
      >
        <AppDialogHeader>
          <AppDialogTitle>{t(copy.title)}</AppDialogTitle>
          <AppDialogDescription data-organize-delete-scope="true">
            {t(copy.description, { name: dialog.name, count: dialog.count })}
          </AppDialogDescription>
        </AppDialogHeader>
        {state.errorCode ? <OrganizeErrorLine code={state.errorCode} kind={dialog.kind} /> : null}
        <AppDialogFooter>
          <AppButton
            variant="secondary"
            onClick={onClose}
            disabled={state.busy}
            data-organize-delete-cancel="true"
            autoFocus
          >
            {t("actions.cancel")}
          </AppButton>
          <AppButton
            variant="danger"
            onClick={onConfirm}
            disabled={state.busy}
            data-organize-delete-confirm="true"
          >
            {state.busy ? (
              <LoaderCircleIcon className="size-4 animate-spin" aria-hidden="true" />
            ) : null}
            {t("library.organize.delete_dialog.confirm")}
          </AppButton>
        </AppDialogFooter>
      </AppDialogContent>
    </AppDialog>
  );
}
