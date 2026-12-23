using System.Text;

namespace MinimalAD.Core.Screenshot;

/// <summary>Language choice and text clean-up for the text recognition built into Windows.</summary>
public static class OcrText
{
    /// <summary>
    /// The remembered language, otherwise a Chinese or Japanese one: those recognizers also read Latin letters,
    /// while the Latin ones turn Chinese text into garbage. Null when nothing is installed.
    /// </summary>
    public static string? ChooseLanguage(IReadOnlyList<string> installed, string? saved) =>
        installed.FirstOrDefault(tag => tag.Equals(saved, StringComparison.OrdinalIgnoreCase))
        ?? installed.FirstOrDefault(tag => tag.StartsWith("zh", StringComparison.OrdinalIgnoreCase))
        ?? installed.FirstOrDefault(tag => tag.StartsWith("ja", StringComparison.OrdinalIgnoreCase))
        ?? installed.FirstOrDefault();

    /// <summary>
    /// Windows separates every Chinese or Japanese character and full-width punctuation mark with a space;
    /// removes only those spaces.
    /// </summary>
    public static string CleanLine(string line)
    {
        var result = new StringBuilder(line.Length);
        for (int i = 0; i < line.Length; i++)
        {
            bool extra = line[i] == ' ' && i > 0 && i < line.Length - 1 &&
                         (IsWidePunctuation(line[i - 1]) || IsWidePunctuation(line[i + 1]) ||
                          (IsCjk(line[i - 1]) && IsCjk(line[i + 1])));
            if (!extra)
            {
                result.Append(line[i]);
            }
        }
        return result.ToString();
    }

    private static bool IsWidePunctuation(char c) => c
        is >= '\u3001' and <= '\u3003'
        or >= '\u3008' and <= '\u3011'
        or >= '\uFF01' and <= '\uFF0F'
        or >= '\uFF1A' and <= '\uFF20';

    private static bool IsCjk(char c) => c
        is >= '\u3005' and <= '\u30FF' // includes kana
        or >= '\u3400' and <= '\u4DBF'
        or >= '\u4E00' and <= '\u9FFF'
        or >= '\uF900' and <= '\uFAFF';
}
