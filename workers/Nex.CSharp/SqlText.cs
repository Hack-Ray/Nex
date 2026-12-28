using System.Text.RegularExpressions;

namespace Nex.CSharp;

/// <summary>
/// Whether a text is probably SQL. It must start like a statement and go on like one, so that
/// `Select a file` and `Update failed` are none.
/// </summary>
internal static partial class SqlText
{
    /// <summary>A name in one or more parts. U+FDD0 stands for what is not known.</summary>
    private const string Part = @"(?>\[[^\]]+\]|""[^""]+""|[\w@#$\uFDD0]+)";
    private const string Name = "(?>" + Part + @"(?: ?\.{1,3} ?" + Part + ")*)";
    private const string Top = @"(?:top ?(?:\([^)]*\)|\d+|\uFDD0) ?(?:percent )?)?";
    /// <summary>`UPDATE Orders AS o SET`. The words are for sentences such as `Update files and set x = 1`.</summary>
    private const string Alias = @"(?:(?:as )?(?!(?:with|and|or|to|then) )" + Part + " )?";
    private const string Kinds = "(?:table|proc|procedure|function|trigger|(?:columnstore )?index|schema|synonym|type|sequence)";
    private const string Lists = @"(?: ?(?:with ?)?\([^)]*\)){0,2}";
    private const string Switches = "(?:nocount|xact_abort|quoted_identifier|ansi_nulls|ansi_padding|ansi_warnings|arithabort|concat_null_yields_null|identity_insert " + Name + ")";

    private const RegexOptions Options = RegexOptions.IgnoreCase | RegexOptions.CultureInvariant;

    public static bool Is(string text)
    {
        // What an unknown part is does not matter here.
        text = Hidden().Replace(text.Replace('\uFDD1', '\uFDD0'), m => m.Value[0] == '\'' ? "''" : " ");
        // One space each keeps the patterns below simple and fast.
        text = Space().Replace(Start().Replace(text, ""), " ");
        if (!Statement().IsMatch(text) || Sentence().IsMatch(text))
            return false;
        // `Delete file from server` is like `DELETE o FROM Orders`. People write a sentence
        // with one capital letter; SQL has something else that tells.
        return !(char.IsUpper(text[0]) && text.Length > 1 && char.IsLower(text[1])) || Evidence().IsMatch(text);
    }

    /// <summary>Quoted text and comments can have sentences.</summary>
    [GeneratedRegex(@"'[^']*'|--[^\r\n]*|/\*[\s\S]*?\*/")]
    private static partial Regex Hidden();

    [GeneratedRegex(@"\s+")]
    private static partial Regex Space();

    /// <summary>What can come before the statement that tells.</summary>
    [GeneratedRegex(@"\A(?:[\s;('\uFEFF]+|use\s+" + Part + @"(?:\s*;|\s+go\s|[ \t]*[\r\n])|begin\s+(?=(?:select|insert|update|delete|merge|exec|execute|declare|set|if|begin)\b))+", Options)]
    private static partial Regex Start();

    [GeneratedRegex(@"\A(?:"
        + @"select\b ?(?:.*?\bfrom\b ?(?:\(|" + Part + @")|(?:distinct )?" + Top + @"(?:[\d@*'(-]|(?:case|null)\b|next value for\b|" + Name + @"\())"
        + @"|insert " + Top + @"(?:into )?" + Name + Lists + @" ?(?:output\b.*?)?(?:values ?[(\uFDD0]|\(? ?select\b|exec\b|execute\b|default values\b)"
        + @"|insert into " + Name + Lists + @" ?\uFDD0"
        + @"|update " + Top + Name + " " + Alias + @"(?:with ?\([^)]*\) ?)?set (?:[^=]*=|\uFDD0)"
        + @"|delete " + Top + @"(?:from\b ?" + Name + @"|" + Name + @" (?:with ?\([^)]*\) ?)?(?:from|where)\b ?" + Part + @")"
        + @"|merge " + Top + @"(?:into )?" + Name + @"(?>.*?\busing\b).*?\bon\b"
        + @"|with xmlnamespaces ?\("
        + @"|with (?:recursive )?" + Part + @" ?(?:\([^)]*\) ?)?as ?\("
        + @"|exec(?:ute)?\b ?(?:\(|" + Name + @"(?!:(?!\w)| :(?![\w\uFDD0])))"
        + @"|call " + Name + @"\("
        + @"|(?:create|alter|create or alter|drop) (?:(?:unique|clustered|nonclustered|temp|temporary) )*" + Kinds + @" (?:if exists )?" + Name
        + @"|(?:create|alter|create or alter) view " + Name + @" ?(?:\([^)]*\) ?)?(?:with|as)\b"
        + @"|drop view (?:if exists )?" + Name
        + @"|truncate table " + Name
        + @"|bulk insert " + Name + @" from\b"
        + @"|\{ ?(?:\? ?= ?)?call " + Name
        + @"|declare (?:@\w+ |" + Part + @" (?:\w+ )*cursor\b)"
        + @"|set (?:@\w+ ?=|" + Switches + @" (?:on|off)\b|(?:rowcount|lock_timeout) [\d@-]|dateformat \w|transaction isolation\b)"
        + @"|(?:if|while) (?:\( ?)?(?:not )?(?:exists ?\(|object_id ?\(|col_length ?\(|\( ?select\b|\(? ?@|\d+ ?[=<>])"
        + @"|begin (?:tran|transaction|try)\b"
        + @")", Options)]
    private static partial Regex Statement();

    /// <summary>An article where SQL has a name. `a` can also be an alias.</summary>
    [GeneratedRegex(@"\b(?:select|insert|into|update|delete|from|execute|table|view|function|procedure|index|type) (?:(?:an|the|your|this|these) \w"
        + @"|a (?!(?:from|as|set|where|with|join|inner|left|right|full|cross|outer|order|group|union|except|intersect|having|output|values|for|on|option|select|exec)\b)\w)", Options)]
    private static partial Regex Sentence();

    [GeneratedRegex(@"[=*@\[;]|\w\.\w|\b(?:From|Into|Set|Where|Values|Using|As|Exec|Table|Procedure|FROM|INTO|SET|WHERE|VALUES|USING|AS|TABLE|PROCEDURE)\b.*\S"
        + @"|(?i:\bvalues ?\(|\b(?:order|group) by\b|\b(?:count|sum|min|max) ?\()")]
    private static partial Regex Evidence();
}
