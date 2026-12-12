package com.zesp.agent;

/** Hand-written JSON output: a tree has thousands of strings and org.json would allocate an object per node. */
final class Json {
    private Json() {
    }

    static StringBuilder string(StringBuilder out, CharSequence value) {
        out.append('"');
        for (int i = 0; i < value.length(); i++) {
            char c = value.charAt(i);
            switch (c) {
                case '"':
                    out.append("\\\"");
                    break;
                case '\\':
                    out.append("\\\\");
                    break;
                case '\n':
                    out.append("\\n");
                    break;
                case '\r':
                    out.append("\\r");
                    break;
                case '\t':
                    out.append("\\t");
                    break;
                default:
                    if (c < 0x20) {
                        out.append(String.format("\\u%04x", (int) c));
                    } else {
                        out.append(c);
                    }
            }
        }
        return out.append('"');
    }

    static String error(String message) {
        return string(new StringBuilder("{\"message\":"), message).append('}').toString();
    }
}
