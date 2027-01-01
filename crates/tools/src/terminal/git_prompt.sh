# The interactive shell evaluates this before each prompt. Keep the previous
# status, leave profile customizations intact and avoid exporting this hook.
builtin printf '\033]133;D;%s\a' "$?"
builtin export -n PROMPT_COMMAND
if [[ ${PS1-} != *']133;'* ]]; then
    PS1='\[\e]133;A\a\]'${PS1-}'\[\e]133;B\a\]'
fi
if [[ ${PS0-} != *']133;'* ]]; then
    PS0='\e]133;C\a'${PS0-}
fi
