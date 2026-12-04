export class OpxError extends Error {
  readonly code: string;
  readonly details?: unknown;
  constructor(code: string, message: string, details?: unknown) {
    super(message);
    this.name = "OpxError";
    this.code = code;
    this.details = details;
  }
}

export function asOpxError(value: unknown): OpxError {
  if (value instanceof OpxError) return value;
  if (value && typeof value === "object") {
    const item = value as { code?: unknown; message?: unknown; details?: unknown };
    if (typeof item.code === "string" && typeof item.message === "string") return new OpxError(item.code, item.message, item.details);
  }
  return new OpxError("OPX_OPERATION_FAILED", value instanceof Error ? value.message : "The OPX operation failed.");
}
