;; Decompress LZSA2 stream
;; Input: ESI = compressed data
;;        EDI = output buffer
;; Output: CF = 0 if success, EDI = end of written data
;; Broken: EAX, EBX, ECX, EDX, ESI, EBP
unlzsa2:
    mov [unl_sp], esp
    mov [unl_out_start], edi

    lodsd
    add eax, edi
    mov [unl_out_limit], eax

    lodsd
    add eax, esi
    mov [unl_in_end], eax

.frame:
    ; Frame length: 17-bit size + bit7 = uncompressed. 00 00 00 marks the end
    mov ebp, [unl_in_end]
    movzx ecx, word [esi]
    inc esi
    inc esi
    a32 lodsb
    test al, 0x7E
    jnz unl_error
    mov bl, al
    and eax, 1
    shl eax, 16
    or ecx, eax
    lea eax, [esi + ecx]                ; end of frame
    cmp eax, ebp
    ja unl_error
    test bl, 0x80
    jnz .stored
    test ecx, ecx
    jz .done
    mov ebp, eax
    xor edx, edx
    mov byte [unl_nibble], dl

.command:
    cmp esi, ebp
    jae .frame                          ; end of block
    a32 lodsb
    mov bl, al                          ; token XYZ|LL|MMM
    movzx ecx, al
    shr ecx, 3
    and ecx, 3
    cmp ecx, 3
    jne .literals
    call unl_getlen                     ; ECX = 3 + continuation
.literals:
    call unl_copy_literals
    cmp esi, ebp
    jae .frame                          ; last command is literals only

    ; offset (XYZ)
    mov al, bl
    and al, 0xE0
    cmp al, 0x40
    jb .off5
    cmp al, 0x80
    jb .off9
    cmp al, 0xC0
    jb .off13
    je .off16
    jmp .match_len                      ; 111 = rep-match (keep EDX as-is)
.off5:
    call unl_getnibble
    shl eax, 1
    test bl, 0x20
    jz .off5_z
    or al, 1
.off5_z:
    xor eax, 0x1E
    inc eax
    mov edx, eax
    jmp .match_len
.off9:
    a32 lodsb
    movzx eax, al
    test bl, 0x20
    jz .off9_z
    or eax, 0x100
.off9_z:
    xor eax, 0xFF
    inc eax
    mov edx, eax
    jmp .match_len
.off13:
    call unl_getnibble
    shl eax, 9
    mov edx, eax
    a32 lodsb
    mov dl, al
    test bl, 0x20
    jz .off13_z
    or edx, 0x100
.off13_z:
    xor edx, 0x1EFF
    add edx, 512 + 1
    jmp .match_len
.off16:
    movzx edx, word [esi]
    inc esi
    inc esi
    xchg dh, dl
    xor edx, 0xFFFF
    inc edx

.match_len:
    movzx ecx, bl
    and ecx, 7
    cmp ecx, 7
    jne .short_match
    mov ecx, 9
    call unl_getlen
    test ecx, ecx
    jz .eod
    jmp .copy_match
.short_match:
    add ecx, 2
.copy_match:
    ; Match: copy ECX bytes from EDX bytes back. It cannot reference before the start of output
    mov eax, edi
    sub eax, [unl_out_start]
    test edx, edx
    jz unl_error
    cmp edx, eax
    ja unl_error
    mov eax, [unl_out_limit]
    sub eax, edi
    cmp ecx, eax
    ja unl_error
    push esi
    mov esi, edi
    sub esi, edx
    a32 rep movsb                       ; one byte at a time from the front (overlap is allowed)
    pop esi
    jmp .command

.eod:
    ; EOD marker (end of raw block). It should not normally appear in the stream, but we terminate the block the same way as the original implementation
    mov esi, ebp
    jmp .frame

.stored:
    ; uncompressed frame
    call unl_copy_literals
    jmp .frame

.done:
    clc
    ret

unl_error:
    mov esp, [unl_sp]
    stc
    ret

; Copy ECX bytes from ESI to EDI (input ends at block end EBP, output is limited by the limit)
unl_copy_literals:
    mov eax, ebp
    sub eax, esi
    cmp ecx, eax
    ja unl_error
    mov eax, [unl_out_limit]
    sub eax, edi
    cmp ecx, eax
    ja unl_error
    a32 rep movsb
    ret

; Read a nibble (4 bits) into EAX. If unavailable, read 1 byte, return the upper 4 bits, and keep the lower bits for later
; (unl_nibble bit7 = there is a kept nibble)
unl_getnibble:
    movzx eax, byte [unl_nibble]
    test al, al
    jz .read
    and al, 0x0F
    mov byte [unl_nibble], 0
    ret
.read:
    a32 lodsb
    movzx eax, al
    push eax
    and al, 0x0F
    or al, 0x80
    mov [unl_nibble], al
    pop eax
    shr eax, 4
    ret

; Length continuation: ECX = value when the token field is full (literal 3, match 9).
; nibble → byte → word. If the byte becomes 256, it indicates EOD and ECX = 0
unl_getlen:
    call unl_getnibble
    add ecx, eax
    cmp eax, 15
    jne .done
    a32 lodsb
    movzx eax, al
    add ecx, eax
    cmp ecx, 257
    je .long
    cmp ecx, 256
    jne .done
    xor ecx, ecx
.done:
    ret
.long:
    movzx ecx, word [esi]
    inc esi
    inc esi
    ret
