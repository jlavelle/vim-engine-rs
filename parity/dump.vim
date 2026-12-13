" Runs one parity case in Vim and writes Vim's state as JSON.
" The harness passes the case file and the output file in g:parity_case and g:parity_out.

let s:case = json_decode(join(readfile(g:parity_case), "\n"))

for s:option in s:case.vimOptions
  execute 'set ' .. s:option
endfor
for s:mapping in s:case.vimMappings
  execute s:mapping
endfor

" TERM=dumb makes a typed CTRL-H the <BS> key (terminfo kb), which Vim records as K_BS; a real terminal sends 0x7f for <BS>.
let &t_kb = "\x7f"

" The engine leaves quitting to its host, and a quit Vim leaves nothing to compare.
nnoremap ZZ <Nop>
nnoremap ZQ <Nop>

clearjumps
delmarks!
call setpos("''", [0, 1, 1, 0])

" The engine's columns are UTF-16 indices, counting each composing character and each half of a surrogate pair.
func s:Utf16Col(lnum, bytecol) abort
  if a:bytecol >= v:maxcol - 1
    return 'MAXCOL'
  endif
  let l:line = getline(a:lnum)
  if a:lnum < 1 || a:lnum > line('$') || a:bytecol >= strlen(l:line)
    return strutf16len(l:line, v:true) + a:bytecol - strlen(l:line)
  endif
  return utf16idx(l:line, a:bytecol, v:true)
endfunc

func s:Pos(lnum, bytecol) abort
  return [a:lnum - 1, s:Utf16Col(a:lnum, a:bytecol)]
endfunc

func s:Mark(name) abort
  let l:pos = getpos("'" .. a:name)
  if l:pos[1] == 0 || (a:name =~# '[A-Z]' && l:pos[0] != bufnr())
    return v:null
  endif
  return s:Pos(l:pos[1], l:pos[2] - 1)
endfunc

func s:Bytes(text) abort
  let l:bytes = []
  for l:i in range(strlen(a:text))
    call add(l:bytes, char2nr(a:text[l:i]))
  endfor
  return l:bytes
endfunc

func s:Registers() abort
  let l:registers = {}
  for l:name in split('"0123456789abcdefghijklmnopqrstuvwxyz-./', '\zs')
    let l:type = getregtype(l:name)
    let l:text = getreg(l:name)
    if l:type ==# '' || (l:text ==# '' && l:type ==# 'v')
      continue
    endif
    let l:kind = l:type ==# 'v' ? 'char' : l:type ==# 'V' ? 'line' : 'block'
    if l:kind ==# 'line'
      let l:text = substitute(l:text, '\n$', '', '')
    endif
    let l:registers[l:name] = {'text': l:text, 'kind': l:kind}
    if stridx(l:text, "\x80") >= 0
      let l:registers[l:name].bytes = s:Bytes(l:text)
      let l:registers[l:name].text = ''
    endif
  endfor
  return l:registers
endfunc

func s:Folds() abort
  let l:levels = []
  let l:closed = []
  let l:lnum = 1
  while l:lnum <= line('$')
    call add(l:levels, foldlevel(l:lnum))
    let l:lnum += 1
  endwhile
  let l:lnum = 1
  while l:lnum <= line('$')
    if foldclosed(l:lnum) != -1
      call add(l:closed, [foldclosed(l:lnum) - 1, foldclosedend(l:lnum) - 1])
      let l:lnum = foldclosedend(l:lnum)
    endif
    let l:lnum += 1
  endwhile
  return {'levels': l:levels, 'closed': l:closed}
endfunc

" The mappings as :map, :map!, :lmap and :tmap list them, less the two the harness makes for itself.
func s:Maps() abort
  let l:lines = []
  for l:command in ['map', 'map!', 'lmap', 'tmap']
    for l:line in split(execute(l:command), "\n")
      if l:line !=# 'No mapping found' && l:line !~# '^n  Z[ZQ] '
        call add(l:lines, l:line)
      endif
    endfor
  endfor
  return l:lines
endfunc

func s:Dump(stuck) abort
  let l:mode = mode(1)
  let l:cursor = getcurpos()
  let l:state = a:stuck ? {'stuck': v:true} : {}
  let l:state.lines = getline(1, '$')
  let l:state.mode = l:mode
  let l:state.cursor = s:Pos(l:cursor[1], l:cursor[2] - 1)
  let l:state.curswant = l:cursor[4] >= v:maxcol ? 'MAXCOL' : l:cursor[4] - 1
  let l:view = winsaveview()
  let l:state.topline = l:view.topline - 1
  let l:state.leftcol = l:view.leftcol
  if l:mode =~# "^[vV\<C-v>sS\<C-s>]"
    let l:anchor = getpos('v')
    let l:state.visual = {
          \ 'kind': l:mode[0] =~# '[vs]' ? 'char' : l:mode[0] =~# '[VS]' ? 'line' : 'block',
          \ 'anchor': s:Pos(l:anchor[1], l:anchor[2] - 1),
          \ 'cursor': l:state.cursor,
          \ 'toEol': l:cursor[4] >= v:maxcol ? v:true : v:false}
  endif
  let l:last = visualmode()
  if l:last !=# ''
    let l:state.lastVisual = l:last ==# 'v' ? 'char' : l:last ==# 'V' ? 'line' : 'block'
  endif
  if l:mode =~# '^c'
    let l:state.cmdline = {'type': getcmdtype(), 'text': getcmdline()}
  endif
  if reg_recording() !=# ''
    let l:state.recording = reg_recording()
  endif
  let l:state.registers = s:Registers()
  let l:state.maps = s:Maps()
  let l:state.searchForward = v:searchforward
  let l:marks = {}
  for l:name in split("abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ'\"^.[]<>", '\zs')
    let l:pos = s:Mark(l:name)
    if l:pos isnot v:null
      let l:marks[l:name] = l:pos
    endif
  endfor
  let l:state.marks = l:marks
  let [l:jumps, l:jumpIndex] = getjumplist()
  let l:state.jumps = {'list': map(l:jumps, {_, j -> s:Pos(j.lnum, j.col)}), 'index': l:jumpIndex}
  let [l:changes, l:changeIndex] = getchangelist()
  let l:state.changes = {'list': map(l:changes, {_, c -> s:Pos(c.lnum, c.col)}), 'index': l:changeIndex}
  let l:state.folds = s:Folds()
  let l:tree = undotree()
  let l:state.undo = {'seqCur': l:tree.seq_cur, 'seqLast': l:tree.seq_last}
  call writefile([json_encode(l:state)], g:parity_out)
  qall!
endfunc

" Vim inserts characters waiting in typeahead as one string (insertchar() in src/edit.c), which nobody typing
" ever triggers. An InsertCharPre autocommand turns that off, so each key goes in alone, as typed.
autocmd InsertCharPre * :
" Keys go in a command at a time, each once Vim waits for more, as a person types them. With the next command's
" keys waiting, Vim reads <Esc> and the next key as the start of a terminal response such as <Esc>], and expands a
" later key's mapping while it checks for typeahead, so that an error in between throws the expansion away. A
" command's own keys go in together, because a key fed while Vim waits to complete a mapping ends the wait.
let s:chunks = s:case.vimKeys

func s:FeedNext(timer) abort
  if empty(s:chunks)
    call timer_stop(a:timer)
    " SafeState never comes while a command waits for more keys, so then report the state it waits in.
    call timer_start(5000, {-> s:Dump(v:true)})
    return
  endif
  call feedkeys(eval('"' .. remove(s:chunks, 0) .. '"'), 't')
endfunc

autocmd SafeState * if empty(s:chunks) | call s:Dump(v:false) | endif
call feedkeys(eval('"' .. remove(s:chunks, 0) .. '"'), 't')
call timer_start(1, function('s:FeedNext'), {'repeat': -1})
