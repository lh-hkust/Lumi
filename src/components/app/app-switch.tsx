import type * as React from "react";

import { Switch, SwitchThumb } from "@/components/ui/switch";

// Adapter layer (design-principles.md): the capsule switch — "controls use
// Switch, not Checkbox". The thumb ships assembled inside so consumers
// configure behavior (checked / onCheckedChange / disabled), never structure.

export type AppSwitchProps = Omit<React.ComponentProps<typeof Switch>, "children">;

export function AppSwitch(props: AppSwitchProps) {
  return (
    <Switch {...props}>
      <SwitchThumb />
    </Switch>
  );
}
