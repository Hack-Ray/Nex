namespace Nex.CSharp;

/// <summary>
/// Evaluates conditions such as `'$(Configuration)|$(Platform)' == 'Debug|x64'`.
/// The answer is null when it depends on something that the files do not tell.
/// </summary>
internal sealed class Condition
{
    /// <param name="Text">The value, where unknown parts are empty.</param>
    /// <param name="Undefined">Uses a property that no file defines.</param>
    /// <param name="Unknown">Uses something that has several values or cannot be evaluated.</param>
    public readonly record struct Operand(string Text, bool Undefined, bool Unknown);

    private const int MaxDepth = 100;

    private readonly List<string> _tokens;
    private readonly Func<string, Operand> _expand;
    private readonly Func<string, bool?> _exists;
    private readonly Action<string, string> _compared;
    private int _next;
    private int _depth;

    private Condition(List<string> tokens, Func<string, Operand> expand, Func<string, bool?> exists, Action<string, string> compared)
    {
        _compared = compared;
        _tokens = tokens;
        _expand = expand;
        _exists = exists;
    }

    /// <param name="compared">Gets both sides of each comparison as they are written.</param>
    public static bool? Evaluate(string? text, Func<string, Operand> expand, Func<string, bool?> exists, Action<string, string> compared)
    {
        if (string.IsNullOrWhiteSpace(text))
            return true;
        if (Tokens(text) is not { } tokens)
            return null;
        var condition = new Condition(tokens, expand, exists, compared);
        try
        {
            var result = condition.Or();
            return condition._next == tokens.Count ? result : null;
        }
        catch (FormatException)
        {
            return null;
        }
    }

    private static List<string>? Tokens(string text)
    {
        var tokens = new List<string>();
        for (var i = 0; i < text.Length;)
        {
            if (char.IsWhiteSpace(text[i]))
            {
                i++;
                continue;
            }
            var start = i;
            if (text[i] == '\'')
            {
                i = text.IndexOf('\'', i + 1) + 1;
                if (i == 0)
                    return null;
            }
            else if (text.AsSpan(i).StartsWith("$("))
            {
                i = text.IndexOf(')', i) + 1;
                if (i == 0)
                    return null;
            }
            else if (i + 1 < text.Length && text.Substring(i, 2) is "==" or "!=" or "<=" or ">=")
            {
                i += 2;
            }
            else if (text[i] is '(' or ')' or '!' or '<' or '>')
            {
                i++;
            }
            else
            {
                while (i < text.Length && !char.IsWhiteSpace(text[i]) && !"()!<>='$".Contains(text[i]))
                    i++;
                if (i == start)
                    return null;
            }
            tokens.Add(text[start..i]);
        }
        return tokens;
    }

    private bool Take(string token)
    {
        if (_next >= _tokens.Count || !_tokens[_next].Equals(token, StringComparison.OrdinalIgnoreCase))
            return false;
        _next++;
        return true;
    }

    private bool? Or()
    {
        var result = And();
        while (Take("or"))
        {
            var other = And();
            result = result == true || other == true ? true : result == false && other == false ? false : null;
        }
        return result;
    }

    private bool? And()
    {
        if (++_depth > MaxDepth)
            throw new LimitException("a condition is nested too deeply");
        var result = Not();
        while (Take("and"))
        {
            var other = Not();
            result = result == false || other == false ? false : result == true && other == true ? true : null;
        }
        _depth--;
        return result;
    }

    private bool? Not()
    {
        var isNot = false;
        while (Take("!"))
            isNot = !isNot;
        return isNot ? !Term() : Term();
    }

    private bool? Term()
    {
        if (Take("("))
        {
            var inner = Or();
            return Take(")") ? inner : throw new FormatException();
        }
        if (_next + 1 < _tokens.Count && _tokens[_next + 1] == "(")
        {
            var isExists = _tokens[_next].Equals("Exists", StringComparison.OrdinalIgnoreCase);
            _next += 2;
            var path = Value();
            if (!Take(")"))
                throw new FormatException();
            return isExists && path is { Undefined: false, Unknown: false } ? _exists(path.Text) : null;
        }
        var left = Value();
        var operation = _next < _tokens.Count ? _tokens[_next] : "";
        if (operation is not ("==" or "!=" or "<" or ">" or "<=" or ">="))
            return left is { Undefined: false, Unknown: false } && bool.TryParse(left.Text, out var value) ? value : null;
        _next++;
        if (_next < _tokens.Count)
            _compared(_tokens[_next - 2].Trim('\''), _tokens[_next].Trim('\''));
        var right = Value();
        if (left.Unknown || right.Unknown || operation is not ("==" or "!="))
            return null;
        var equal = left.Text.Trim().Equals(right.Text.Trim(), StringComparison.OrdinalIgnoreCase);
        // A property that no file defines is usually empty, but the build can set it. So
        // `'$(X)' == ''` holds, while `'$(X)' == 'true'` is a switch with an unknown position.
        if ((left.Undefined || right.Undefined) && equal != (operation == "=="))
            return null;
        return equal == (operation == "==");
    }

    private Operand Value()
    {
        if (_next >= _tokens.Count)
            throw new FormatException();
        return _expand(_tokens[_next++].Trim('\''));
    }
}
