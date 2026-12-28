using System.Text.RegularExpressions;

namespace Nex.CSharp;

/// <summary>
/// Whether a text is probably SQL. It must start like a statement and go on like one, so that
/// `Select a file` and `Update failed` are none.
/// </summary>
internal static partial class SqlText
{
    /// <summary>A name in one or more parts. U+FDD0 stands for what is not known.</summary>
    private const string Part = @"(?:\[[^\]]+\]|""[^""]+""|[\w@#$\uFDD0]+)";
    private const string Name = Part + @"(?:\s*\.{1,3}\s*" + Part + @")*";
    private const string Top = @"(?:top\s*(?:\([^)]*\)|\d+|\uFDD0)\s*(?:percent\s+)?)?";
    private const string Kinds = "(?:table|view|proc|procedure|function|trigger|index|schema|synonym|type|sequence)";

    private const RegexOptions Options = RegexOptions.IgnoreCase | RegexOptions.CultureInvariant;

    public static bool Is(string text)
    {
        text = Start().Replace(Hidden().Replace(text, "''"), "");
        if (!Statement().IsMatch(text) || Sentence().IsMatch(text))
            return false;
        // `Delete file from server` is like `DELETE o FROM Orders`. People write a sentence
        // with one capital letter; SQL has something else that tells.
        return !(char.IsUpper(text[0]) && text.Length > 1 && char.IsLower(text[1])) || Evidence().IsMatch(text);
    }

    /// <summary>Quoted text and comments can have sentences.</summary>
    [GeneratedRegex(@"'[^']*'|--[^\r\n]*|/\*[\s\S]*?\*/")]
    private static partial Regex Hidden();

    [GeneratedRegex(@"\A[\s;('\uFEFF]+")]
    private static partial Regex Start();

    [GeneratedRegex(@"\A(?:"
        + @"select\b\s*(?:[\s\S]*?\bfrom\s*(?:\(|" + Part + @")|(?:distinct\s+)?" + Top + @"(?:[\d@*'(]|" + Name + @"\())"
        + @"|insert\s+" + Top + @"(?:into\s+)?" + Name + @"\s*(?:\([^)]*\)\s*)?(?:with\s*\([^)]*\)\s*)?(?:output\b[\s\S]*?)?(?:values\s*\(|select\b|exec\b|execute\b|default\s+values\b)"
        + @"|update\s+" + Top + Name + @"\s+(?:with\s*\([^)]*\)\s*)?set\s+[^=]*="
        + @"|delete\s+" + Top + @"(?:from\s*" + Name + @"|" + Name + @"\s+(?:from|where)\s*" + Part + @")"
        + @"|merge\s+" + Top + @"(?:into\s+)?" + Name + @"[\s\S]*?\busing\b[\s\S]*?\bon\b"
        + @"|with\s+" + Part + @"\s*(?:\([^)]*\)\s*)?as\s*\("
        + @"|exec(?:ute)?\s*(?:\(|" + Name + @")"
        + @"|(?:create|alter|create\s+or\s+alter|drop)\s+(?:(?:unique|clustered|nonclustered)\s+)*" + Kinds + @"\s+(?:if\s+exists\s+)?" + Name
        + @"|truncate\s+table\s+" + Name
        + @"|declare\s+@\w+\s"
        + @"|set\s+(?:@\w+\s*=|(?:nocount|xact_abort|quoted_identifier|ansi_nulls)\s+(?:on|off)\b|transaction\s+isolation\b)"
        + @"|if\s+(?:not\s+)?exists\s*\("
        + @"|begin\s+(?:tran|transaction|try)\b"
        + @")", Options)]
    private static partial Regex Statement();

    /// <summary>An article where SQL has a name. `a` can also be an alias.</summary>
    [GeneratedRegex(@"\b(?:select|insert|into|update|delete|from|execute|table|view|function|procedure|index|type)\s+(?:(?:an|the|your|this|these)\s+\w"
        + @"|a\s+(?!(?:from|as|set|where|with|join|inner|left|right|full|cross|outer|order|group|union|except|intersect|having|output|values|for|on|option)\b)\w)", Options)]
    private static partial Regex Sentence();

    [GeneratedRegex(@"[=*@\[;]|\w\.\w|\b(?:From|Into|Set|Where|Values|Using|As|Exec|Table|Procedure|FROM|INTO|SET|WHERE|VALUES|USING|AS|TABLE|PROCEDURE)\b.*\S")]
    private static partial Regex Evidence();
}
