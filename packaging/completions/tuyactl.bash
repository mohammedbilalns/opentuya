# bash completion for tuyactl
_tuyactl_completions() {
  local cur prev
  COMPREPLY=()
  cur="${COMP_WORDS[COMP_CWORD]}"
  prev="${COMP_WORDS[COMP_CWORD-1]}"

  if [[ ${COMP_CWORD} -eq 1 ]]; then
    COMPREPLY=( $(compgen -W "discover device status channel group watch" -- "${cur}") )
    return 0
  fi

  case "${COMP_WORDS[1]}" in
    device)
      [[ ${COMP_CWORD} -eq 2 ]] && COMPREPLY=( $(compgen -W "inspect" -- "${cur}") )
      ;;
    channel|group)
      [[ ${COMP_CWORD} -eq 2 ]] && COMPREPLY=( $(compgen -W "set" -- "${cur}") )
      ;;
    watch)
      COMPREPLY=( $(compgen -W "--waybar --json --home --socket" -- "${cur}") )
      ;;
    *)
      case "${prev}" in
        --state) COMPREPLY=( $(compgen -W "on off" -- "${cur}") ) ;;
      esac
      ;;
  esac
}
complete -F _tuyactl_completions tuyactl
