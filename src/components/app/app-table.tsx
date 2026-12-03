import type * as React from "react";

import {
  Table,
  TableBody,
  TableCaption,
  TableCell,
  TableFooter,
  TableHead,
  TableHeader,
  TableRow,
} from "@/components/ui/table";

// Adapter layer (design-principles.md): header/row encapsulation — the only
// table surface pages may use. The compound parts carry the shared styling
// (borders, hover, alignment) so pages only declare content.

export function AppTable(props: React.ComponentProps<typeof Table>) {
  return <Table {...props} />;
}

export function AppTableHeader(props: React.ComponentProps<typeof TableHeader>) {
  return <TableHeader {...props} />;
}

export function AppTableBody(props: React.ComponentProps<typeof TableBody>) {
  return <TableBody {...props} />;
}

export function AppTableFooter(props: React.ComponentProps<typeof TableFooter>) {
  return <TableFooter {...props} />;
}

export function AppTableRow(props: React.ComponentProps<typeof TableRow>) {
  return <TableRow {...props} />;
}

export function AppTableHead(props: React.ComponentProps<typeof TableHead>) {
  return <TableHead {...props} />;
}

export function AppTableCell(props: React.ComponentProps<typeof TableCell>) {
  return <TableCell {...props} />;
}

export function AppTableCaption(props: React.ComponentProps<typeof TableCaption>) {
  return <TableCaption {...props} />;
}
