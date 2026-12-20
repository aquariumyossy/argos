import { describe, expect, it } from "vitest";
import { tableHtmlForPane } from "./chatBlockPane";

describe("tableHtmlForPane", () => {
  it("drops chat column widths so the pane table can fit its own width", () => {
    const table = document.createElement("table");
    table.className = "md-table-resizable";
    table.setAttribute("data-md-resize-ready", "1");
    table.style.tableLayout = "fixed";
    table.style.width = "100%";
    const group = document.createElement("colgroup");
    const col = document.createElement("col");
    col.style.width = "240px";
    group.appendChild(col);
    table.appendChild(group);
    const row = document.createElement("tr");
    const cell = document.createElement("td");
    cell.className = "md-col-resize-cell";
    cell.style.width = "240px";
    cell.textContent = "解除条項の確認内容";
    const handle = document.createElement("span");
    handle.className = "md-col-resizer";
    cell.appendChild(handle);
    row.appendChild(cell);
    table.appendChild(row);

    const html = tableHtmlForPane(table);
    expect(html).toContain("解除条項の確認内容");
    expect(html).not.toContain("colgroup");
    expect(html).not.toContain("table-layout");
    expect(html).not.toContain("240px");
    expect(html).not.toContain("md-col-resizer");
    expect(html).not.toContain("md-table-resizable");
  });
});
