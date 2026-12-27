# bash completion for tuyactl
_tuyactl_completions() {
  local cur prev
  COMPREPLY=()
  cur="${COMP_WORDS[COMP_CWORD]}"
  prev="${COMP_WORDS[COMP_CWORD-1]}"

  if [[ ${COMP_CWORD} -eq 1 ]]; then
    COMPREPLY=( $(compgen -W "list discover status home room device channel group automation watch help --help --version --fixtures" -- "${cur}") )
    return 0
  fi

  case "${COMP_WORDS[1]}" in
    list)
      [[ ${COMP_CWORD} -eq 2 ]] && COMPREPLY=( $(compgen -W "all homes rooms devices channels groups automations" -- "${cur}") )
      ;;
    home|room)
      [[ ${COMP_CWORD} -eq 2 ]] && COMPREPLY=( $(compgen -W "list" -- "${cur}") )
      ;;
    device)
      [[ ${COMP_CWORD} -eq 2 ]] && COMPREPLY=( $(compgen -W "list inspect" -- "${cur}") )
      ;;
    channel|group)
      [[ ${COMP_CWORD} -eq 2 ]] && COMPREPLY=( $(compgen -W "list set" -- "${cur}") )
      ;;
    automation)
      if [[ ${COMP_CWORD} -eq 2 ]]; then
        COMPREPLY=( $(compgen -W "list preview run pause resume runs stop" -- "${cur}") )
      elif [[ ${COMP_WORDS[2]} == run ]]; then
        COMPREPLY=( $(compgen -W "--dry-run --id --json --home --socket" -- "${cur}") )
      fi
      ;;
    watch)
      COMPREPLY=( $(compgen -W "--since --instance --count --waybar --json --home --socket" -- "${cur}") )
      ;;
    *)
      case "${prev}" in
        --state) COMPREPLY=( $(compgen -W "on off" -- "${cur}") ) ;;
      esac
      ;;
  esac
}
complete -F _tuyactl_completions tuyactl
