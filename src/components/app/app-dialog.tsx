import type * as React from "react";
import { useTranslation } from "react-i18next";

import {
  Dialog,
  DialogClose,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
  DialogTrigger,
} from "@/components/ui/dialog";
import { cn } from "@/lib/utils";

// Adapter layer (design-principles.md): the only dialog surface pages may
// use. Compound parts keep the shadcn composition model; the close button's
// screen-reader label is translated here so pages never pass copy, and the
// overlay elevation uses the design-token shadow (shadow-elevation-2).

export function AppDialog(props: React.ComponentProps<typeof Dialog>) {
  return <Dialog {...props} />;
}

export function AppDialogTrigger(props: React.ComponentProps<typeof DialogTrigger>) {
  return <DialogTrigger {...props} />;
}

export function AppDialogClose(props: React.ComponentProps<typeof DialogClose>) {
  return <DialogClose {...props} />;
}

export function AppDialogContent({
  className,
  ...props
}: React.ComponentProps<typeof DialogContent>) {
  const { t } = useTranslation();
  return (
    <DialogContent
      closeLabel={t("actions.close")}
      className={cn("shadow-elevation-2", className)}
      {...props}
    />
  );
}

export function AppDialogHeader(props: React.ComponentProps<typeof DialogHeader>) {
  return <DialogHeader {...props} />;
}

export function AppDialogFooter(props: React.ComponentProps<typeof DialogFooter>) {
  return <DialogFooter {...props} />;
}

export function AppDialogTitle(props: React.ComponentProps<typeof DialogTitle>) {
  return <DialogTitle {...props} />;
}

export function AppDialogDescription(props: React.ComponentProps<typeof DialogDescription>) {
  return <DialogDescription {...props} />;
}
