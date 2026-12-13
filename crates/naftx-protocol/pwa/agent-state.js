// Mirrors AgentState::apply. A snapshot can cover events still in flight.
export function applyChange(state, { seq, change }) {
  if (seq <= state.seq) return true;
  if (seq !== state.seq + 1) return false;
  state.seq = seq;

  switch (change.kind) {
    case "turn_started":
      state.busy = true;
      state.text = "";
      state.tools = [];
      break;
    case "text":
      state.text += change.text;
      break;
    case "text_committed":
      state.text = "";
      break;
    case "tool": {
      const index = state.tools.findIndex(({ id }) => id === change.tool.id);
      state.tools = index === -1 ? [...state.tools, change.tool] :
        state.tools.map((tool, i) => i === index ? change.tool : tool);
      break;
    }
    case "permission_requested":
      state.permissions = [...state.permissions, change.request];
      break;
    case "permission_resolved":
      state.permissions = state.permissions.filter(({ id }) => id !== change.request_id);
      break;
    case "turn_ended":
      state.busy = false;
      break;
  }
  return true;
}
