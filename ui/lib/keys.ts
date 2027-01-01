/** 글자를 조합하는 중인가. WebKit 은 조합을 끝내는 Enter 를 조합이 끝난 뒤의 키로 알리고 keyCode 만 229 로 둔다 */
export const composing = (event: React.KeyboardEvent) => event.nativeEvent.isComposing || event.keyCode === 229;
